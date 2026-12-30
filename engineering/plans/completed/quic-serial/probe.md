# QUIC handshake loss investigation

Follow-up to the [first router run](router.md) on 2026-12-30. The
operator approved a repeat on the same router and all three boards.
The [v1 policy](../../../protocol/serial-quic-v1.md#state-and-failures)
still allows 500 ms for the TLS probe. No extra discovery, serial open,
SDK retry or deadline extension was added.

## Why a single missing datagram mattered

The locked quinn-proto 0.11.19 starts with an RTT estimate of 333 ms
and variation equal to half that estimate. The Initial packet space uses
the estimate plus four times the variation for its first probe timeout.
That gives 999 ms. LabDock abandoned the handshake after 500 ms, before
Quinn could recover even one lost Initial. Dropping the first server
datagram could also leave a partial response. The client correctly
rejected fallback after receiving anything.

A private diagnostic client recorded successful UDP sends before the
first receive, elapsed time and datagram size. For each open, the router
reported packet and byte counters for that UDP source port and service
port from connection tracking. No payload capture or network changes.
All comparisons below observed a direct path.

| Diagnostic series on the original QUIC service | Opens | Silent timeouts |
| --- | ---: | ---: |
| Original settings, initial series | 15/18 | 3 |
| Original settings, alternating order | 12/15 | 3 |
| Client change only, alternating order | 15/15 | 0 |

All six failed attempts sent one 1,200-byte UDP datagram, received
nothing and had no matching router entry. All successful control attempts
had a matching entry. The failed attempts left UART counters unchanged.
This bounds the loss to somewhere before the router's observed UDP flow.
A successful socket send does not prove delivery onto the wire. These
counters cannot identify the dropping hop or establish what happened to
each earlier uninstrumented probe. In two successful modified attempts
Quinn resent at about 122 ms and first received at 149 and 159 ms.

The diagnostic series exclude harness setup runs. An immediate termination
after the local banner left a lease until idle expiry. Waited for release,
then checked active ownership before terminating. Only failed probes
should have unchanged bidirectional UART counters, since an open board
may emit data. Validated the counter filter against successful flows.
One earlier silent pilot and a successful unpaired control before the
second diagnostic executable was ready are outside the series.

## Fix and regression coverage

Set the [initial RTT estimate](../../../../src/quic.rs) to 40 ms on both
endpoints. The estimate leaves room above the observed 26–28 ms typical
first response and schedules recovery at roughly 120 and 360 ms before
any RTT sample. Quinn replaces the estimate with measured timings.
A slower link can transmit extra handshake packets. Complete UDP denial
still fails forced QUIC and permits only auto to use TCP on silence.

In a private TUN, changing only the client recovered the first missing
request but losing the first server response still produced an incomplete
handshake. Changing both endpoints recovered either direction. The
[regression test](../../../../src/quic/client.rs) relays real localhost
QUIC datagrams and drops the first packet on one side per case. Run
`cargo test --locked --features quic handshake_recovers_first_datagram_loss_in_either_direction`.
A control copy with just the RTT line removed timed out. Cargo reused
that control on the first return to the shared debug target. Forced a
rebuild and ran the complete QUIC workspace again.

The isolated [two-PTY harness](../../../../tools/lab/latency/README.md)
used a private first-packet filter scoped to the current UDP service port.
Each case ran five times with two checked exchanges per open. All 40
opens had one admission, matching trace IDs and ACKs, and released.
The client was the patched Linux binary and the host was a synthetic
adapter with the same RTT adjustment. Median setup below includes
authentication after TLS. The 500 ms limit covers TLS alone.

| Path and policy | Selected | Median handshake and authentication ms |
| --- | --- | ---: |
| Drop first client datagram, forced | QUIC | 176.94 |
| Drop first server datagram, forced | QUIC | 191.25 |
| Drop first three client datagrams, forced | QUIC | 418.25 |
| Drop first two server datagrams, auto | QUIC | 189.19 |
| Drop first client datagram, auto | QUIC | 176.79 |
| 100 ms one-way UDP delay, forced | QUIC | 615.57 |
| TCP control | TCP | 44.53 |
| Drop all UDP, auto | TCP | 547.33 |

With blocked UDP, cold p95 was 638.82 ms against 135.33 ms on TCP.
Six UDP datagrams per blocked run were discarded. The fault suite
also passed forced silence, cancellation, lost ACK without replay, idle
expiry, tunnel replacement and lost ready. Formatting, Clippy, 192 Rust
unit tests, one integration test and all eight macOS QUIC interop tests
including controlled Chromium passed.

## Repeat on the router

The run from 18:42 to 18:53 UTC+8 used the same GL-MT2500, Mac, three
strong USB identities, firmware evidence, SDK, baud rate and six-second
workload deadline as the [original run](router.md). Started on Main.
Installed the original private QUIC package for diagnosis, disabled QUIC
while idle, then installed the fixed package. Verified the installed
checksums at each transition. The working tree still used base
`4811a8e43ab64c0f8714136aa80871581db5f589`. Rebuilt both ARM64 targets
with the [same release flags](acceptance.md#q6-regression-and-distribution)
and assembled the OpenWrt archive with `packaging/release.py`'s
`openwrt_archive`. A second build matched all three digests.

| Input or artifact | SHA-256 |
| --- | --- |
| Rust source by the [original method](acceptance.md#measurements-and-build-identity) | `05f10fe31968c2f2fe882bb0f11af6b983e737f37c2c760f1eedd349edc9dc35` |
| macOS arm64 client | `8679c08c19306dcc9358a8a2e65464301ed23154d0d5eeaab23f69a33ed8059c` |
| Linux arm64 musl service | `98096012ed007bc756a95e806e3f777e6cd42a2e0e92163065701d9f2453e047` |
| OpenWrt archive | `484596b0db566996db60a26c84e9705412630233fa9cc80a7240692661dbd2f1` |

The final clients had no diagnostic instrumentation. [Measurements](probe.tsv)
use the same nearest-rank and timing definitions as before. All sessions
below used a direct route. No relay or DERP qualification is inferred.

| Series | Opens | Workload calls | Cold p50 / p95 ms | Reply p50 / p95 ms |
| --- | ---: | ---: | ---: | ---: |
| Five rounds, forced TCP | 15/15 | 600/600 | 155.794 / 409.058 | 17.536 / 186.701 |
| Five rounds, forced QUIC | 15/15 | 600/600 | 176.591 / 386.145 | 17.787 / 171.072 |
| Separate auto, all selected QUIC | 15/15 | 120/120 | 177.200 / 499.405 | 17.583 / 172.073 |
| Additional forced QUIC cold starts | 45/45 | Two identity checks each | 173.700 / 517.368 | — |

Each board contributed 20 of the 60 forced starts in the comparison and
cold series. All three completed the same 200 matched workload calls per
transport. The longest cold start was 703.297 ms including discovery,
604.359 ms of selection and authentication, and serial setup. The trace
does not time TLS separately. The original TLS timeout remained in force.
Established QUIC connections still reported 103 lost packets among
5,034 sent in the five rounds. This run establishes recovery in the
observed conditions, without promising that future starts cannot fail.

Loopback TCP and RFC 2217 passed all three policies. Three concurrent
bridges used one TCP and two QUIC connections, with 7,372 KiB RSS,
780 KiB anonymous RSS, 24 FDs and 777,080 KiB available. The router
still lacks PSS reporting. A busy disable returned busy in 310 ms.
An idle service restart preserved the listener. The installed LuCI
view with the same controlled RPC shim disabled and enabled in 558 and
311 ms, reflected busy leases and unlocked after release.

Across the workload and control series, 110 sessions returned 1,655
validated responses including 220 identity checks. All 103 new-client
traces had distinct connection IDs, matched ACKs and no reception gaps.
Those totals exclude diagnostic starts and the two view-only opens.
No device reset, programming, RF send or network policy change occurred.

The original client worked on the updated host. Disabled QUIC while idle,
verified TCP with no offer and restored Main. All boards worked with
the original client and the updated client selected TCP on Main. Verified
the six installed files and original receipt, all 566 persistent files,
pairing, address and server name. Removed the test staging and candidate
rollback files. The enabled Main service had zero pending work, no UDP
listener and three fresh idle devices. Nothing was released or left
deployed. Earlier package, PSS and cross-platform results remain specific
to their original builds.
