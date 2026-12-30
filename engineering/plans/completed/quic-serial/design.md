# Transport selection for remote serial bridges

## Recommendation

Let a paired host offer QUIC for new `bridge serial` sessions. Keep TCP for
pairing, inventory, management and all other operations. Default the host
switch to off. A capable client uses `auto` unless the caller selects a
transport. The optional Cargo feature implements this design. The default
build still uses TCP. See the [v1 contract](../../../protocol/serial-quic-v1.md)
and [local qualification](acceptance.md).

[Bridge::run](../../../../src/bridge.rs) already makes two connections.
It reads inventory on the first and opens the serial interface on the
second. Choose the second connection before sending the first byte of
`op=serial`. Even opening a port can change modem lines. Losing `ready`
cannot establish that a device was never opened.

| Approach | Cost and failure behavior | Decision |
| --- | --- | --- |
| Inventory over TCP, then one serial connection | Reuses discovery, identity resolution and the approved host address. Adds a QUIC handshake when offered. | First release |
| Open the port on TCP, then hand the session to QUIC | Requires fencing, buffered byte offsets and pending ACK transfer across two connections. A network failure can leave ownership uncertain. | Reject |
| Direct QUIC with cached discovery | Can save a TCP exchange but needs durable server trust, invalidation and fresh device checks. | Reconsider only after measuring cold starts |
| Race two serial opens | Both requests can reach admission. Closing the slower socket cannot undo an open. | Reject |

Racing handshakes alone is possible. Start with a single bounded attempt.
Measure blocked UDP and cold setup before adding another concurrent dial.

## Operator experience

The LuCI control **Enable QUIC for remote serial bridges** allows capable
clients to prefer QUIC. It does not require every client to use it. Show the
configured state, actual UDP listener state, port, active bridge transports
and a short failure reason. The browser console continues to use local rpcd.

| Client policy | No offer, including an older server | Valid offer | UDP unavailable before a peer responds |
| --- | --- | --- | --- |
| `auto` | TCP | Try QUIC | One fresh authenticated TCP connection |
| `tcp` | TCP | Ignore the offer, skip UDP | TCP |
| `quic` | Fail before opening | Require QUIC | Fail before opening |

Use `labdock bridge serial ID --pty --transport auto`. The same option
applies to a local TCP or RFC 2217 bridge. The local endpoint and stdout
contract stay unchanged. Reject the flag on debug commands. An old or
TCP-only client keeps using TCP. A build without QUIC rejects explicit
`quic` and reports the switch as unavailable. For a positive transport
check use `--transport quic`. Keep the default CLI quiet. Expose the actual
choice and reason in opt-in diagnostics and the owner status.

Only an absent capability is a legacy response. Invalid offers, a wrong
certificate, ALPN mismatch, expired credentials, failed authentication,
revocation, stale inventory, busy and policy errors stop the operation.
Never retry those errors on TCP. Treat unclassified errors as failures.
A client requiring QUIC never falls back. The requirement covers the
serial channel. Discovery still needs the trusted TCP path.

## Exchange

1. Use the existing TCP pairing and authentication flow. An upgraded bridge
   requests an optional `serial_quic_v1` offer in its ordinary v1 `list`.
   Only include it for an authenticated paired client with a live listener.
   Leave ordinary list responses, `list.then=serial` and old clients alone.
   Keep the existing frame limit. Test maximum inventory size.
2. Bind the offer to the returned `instance_id` and the listener generation.
   Supply the public TLS certificate and protocol version. Use the same
   numeric IP and actual port as the TCP peer, including ephemeral ports.
   Accept no redirect, new hostname, external trust URL or client credential
   in the offer. Retain the resolved interface ID, identity and settings.
   Close the inventory connection. An offer grants no lease.
3. For QUIC, complete TLS with a dedicated ALPN such as
   `labdock-serial-v1`. Open one bidirectional stream. The client writes
   the authentication hello first. Quinn cannot expose the stream to
   `accept_bi` until the client writes. Finish client authentication on
   that stream. Keep the endpoint and connection alive for its lifetime.
4. Select exactly one authenticated stream. Before any call that can write
   a serial request, permanently disable fallback for this attempt.
   Reuse the pinned v1 request, `ready`, `state=connected`, data, control,
   ping, ACK and close frames. The server checks authorization, instance,
   identity, publication, pending work, drain and exclusive lease again.
   QUIC only accepts this direct serial operation in the first release.
5. On loss, fence input, release the lease through existing cleanup and
   report pending writes as `delivery_unknown`. Do not reopen or replay.
   A new invocation starts with fresh inventory. Preserve the existing
   distinction between a device gap and network loss.

For `auto`, use one monotonic deadline for the initial QUIC probe inside
the existing connection budget. Start evaluation at 500 ms. Only an
explicit path-unreachable result or silence before any peer response
qualifies for transport fallback. Cancel the probe and discard late results
before opening TCP. If the implementation cannot identify silence reliably,
fail closed until it can. Never send the serial request on a losing path.
Keep authentication and application deadlines unchanged.

## Trust and resource ownership

The [current trust model](../../../protocol/physical.md#dashboard-management)
uses Tailscale for server identity and encryption. The Ed25519 challenge
authenticates the client. A successful TCP client proof alone does not
authenticate a server. Restrict this bootstrap to the approved tailnet
or an explicitly paired trusted loopback fixture. A public Internet
listener is outside scope.

Use a listener-scoped TLS identity generated in memory. Scope the trusted
certificate to the current TCP inventory and verify it with rustls, including
the expected name, validity and exact advertised identity. No global root
changes, trust-all verifier, persisted client pin or new pairing step.
Refresh the offer before certificate expiry. Reject a stale generation.
A restart may change the certificate. Verify clock errors and rotation in
the prototype. Never log keys, proofs, certificate material or serial bytes.

Require the existing registered client ID, public key and source IP.
Use a fresh server challenge and a distinct, versioned QUIC purpose for
the client signature. Bind it to the server endpoint, instance, generation,
client ID and the TLS channel. Specify canonical test vectors using
[RFC 9266 channel binding](https://www.rfc-editor.org/rfc/rfc9266.html#section-2)
and [Quinn's TLS exporter](https://docs.rs/quinn/latest/quinn/struct.Connection.html#method.export_keying_material)
before implementation. Preserve the existing TCP proof byte for byte.
Reject cross-connection proofs. Disable early data and address migration.
No serial data, authentication or control belongs in 0-RTT.

[Access](../../../../src/management.rs) tracks TCP descriptors for revocation.
Track a cancellable connection per approved QUIC client session instead.
Register and recheck authorization under the same ownership rules as TCP.
Close only the revoked client's sessions. Never shut down the shared UDP
socket to revoke a client. Keep the serial permit, auth guard and lease
until cleanup finishes. Separate short, bounded handshake work from the
shared stream limit and the capacity reserved for short TCP requests.

One connection carries one serial session and one reliable ordered stream.
Disable datagrams and unidirectional streams. Reject a second stream even
after the first closes. Bound flow control, handshake concurrency, queued
bytes and idle time. Verify idle behavior against bridge pings. A successful
transport write or packet ACK never substitutes for a LabDock ACK. Preserve
backpressure, partial offsets, purge, pause and reconfiguration ordering.
The stream still waits for missing earlier bytes.

## OpenWrt lifecycle

Use the existing [local owner API](../../../../src/service/admin.rs) and
[LuCI package](../../../../packaging/openwrt/README.md). Add a local-only
revision-checked rpcd write such as `serial_transport`. Keep status read-only.
No new remote dashboard mutation or generic shell command. Store the
requested boolean under the protected owner state directory with atomic
writes. A missing setting means off. Keep one owner of this setting.
Headless hosts can use an explicit serve option in place of managed state.
Reject conflicting sources.

Prefer an idle-only live change. Block new serial admission during the
transition. Reject stale revisions, active operations, pending work or
draining. On enable, prepare and validate UDP before persisting and
advertising. On failure unwind the candidate and preserve the prior state.
On disable withdraw the offer, invalidate pending handshakes and release
UDP. Serialize changes with admission and recheck the listener generation.
Never interrupt a running bridge or restart procd implicitly.

Bind the UDP socket to the same verified interface as
[the TCP listener](../../../../src/network.rs). Reject wildcard and LAN
binds. Verify the interface index after binding and on tunnel replacement.
On loss of eligibility, stop admission and fence affected sessions.
On a boot-time UDP failure keep TCP management reachable, omit the offer
and show the degraded state. Recheck on tunnel recovery or explicit retry.
A TCP-only rollback ignores the optional state safely. Document how to
disable the setting before rollback and prevent unexpected reactivation.

Use UDP on the configured TCP port, normally 48200. A TCP-only grant does
not allow UDP. Never edit firewall rules, Tailscale grants or routing.
Check the 1200-byte QUIC Initial requirement on a 1280-byte tunnel MTU.
Keep direct, peer relay and DERP measurements separate.

## Evidence and limitations

The previous local experiment used LabDock at `62d31714` with the serial
diagnostic changes, Quinn 0.11.12 and rustls 0.23.49 on ARM64 Linux musl.
The 95 recorded input hashes matched the checkout before the per-open
trace ID change. See [Q1](q1.tsv) for the new baseline with that change.
Each protocol completed 1,890 sequential interactive exchanges in five rounds.
The simulator used two PTYs, a 7 ms one-way delay and synthetic replies.

| Scenario | Samples per protocol | TCP | Quinn |
| --- | ---: | ---: | ---: |
| Clean complete reply p50 | 300 | 24.85 ms | 25.03 ms |
| Dropped reply tail, complete p50 | 25 | 252.83 ms | 86.88 ms |
| Jitter and 5% random loss, complete p95 | 400 | 250.77 ms | 93.36 ms |
| 250 ms outage, gaps at least 250 ms | 10 | 10 | 10 |

The paired test build grew by 1,749,464 bytes. At 11,520 bytes per second
with 64-byte writes, median server CPU rose from 0.52% to 1.16% of one VM
core. PSS rose from 2,703 to 3,501 KiB. One resource run reported closure
after byte verification. Keeping PTYs alive through teardown resolved the
reproduction. No interactive sample was repeated. The experiment bypassed
production authentication and used a test adapter. It did not measure setup
with this negotiation, real Tailscale routes, SDK deadlines or router load.

## External references

- [RFC 9000, streams](https://www.rfc-editor.org/rfc/rfc9000.html#section-2) and [minimum datagram size](https://www.rfc-editor.org/rfc/rfc9000.html#section-14.1)
- [RFC 9001, early data](https://www.rfc-editor.org/rfc/rfc9001.html#section-9.2) and [RFC 9308, fallback](https://www.rfc-editor.org/rfc/rfc9308.html#section-2)
- [Quinn stream opening](https://docs.rs/quinn/latest/quinn/struct.Connection.html#method.open_bi), [server migration](https://docs.rs/quinn/latest/quinn/struct.ServerConfig.html#method.migration) and [transport limits](https://docs.rs/quinn/latest/quinn/struct.TransportConfig.html)
- [Tailscale grant protocols](https://tailscale.com/docs/reference/syntax/grants) and [tunnel MTU](https://tailscale.com/docs/reference/troubleshooting/network-configuration/tcp-connection-two-devices)
