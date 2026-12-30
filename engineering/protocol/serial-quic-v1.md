# LabDock serial over QUIC v1

This optional extension applies to direct serial bridges. Use the trusted
Tailscale address or a paired loopback fixture. The existing TCP v1 proof
and frame format stay unchanged. Each message has a four-byte big-endian
length and 1 to 262144 bytes of v1 JSON.

## Discovery

A paired client sends a TCP list request with `serial_quic_v1: true`.
The optional response field has exactly four members. The numeric
`version` is 1. The non-nil UUIDs `instance_id` and `generation` identify
the inventory and listener. `certificate` contains the listener's DER
certificate in padded standard Base64. The client uses the exact TCP
peer IP and port. No redirects or persistent trust changes are allowed.
Ordinary list, list with continuation, and unpaired queries get no offer.

## Authentication

Use TLS 1.3 with ALPN `labdock-serial-v1` and name `serial.labdock.invalid`.
Verify validity, name and the exact certificate from discovery. Disable
migration, datagrams, early data, and unidirectional streams. The client
opens one bidirectional stream and sends `op=auth` with `id`, `instance_id`,
and `generation`. The server returns a new UUID in `challenge`.

Sign the UTF-8 string in the [test vector](../../tests/vectors/v1/serial-quic.json)
with the paired Ed25519 key. Join these fields with one slash and no newline.

1. Use the prefix `labdock/v1/serial-quic`.
2. Append the server socket address in Rust SocketAddr display form.
3. Append the instance, generation, client ID and challenge in lower-case
   hyphenated UUID form.
4. Append the 32-byte TLS exporter as padded standard Base64. Use the
   [RFC 9266](https://www.rfc-editor.org/rfc/rfc9266#section-2) label
   `EXPORTER-Channel-Binding` and empty context.

The client sends the 64 signature octets as a JSON array in `signature`.
Verify the registered key, ID and source IP, then register this connection
for revocation and reply with `event=authenticated`. Invalidate the old
generation on disable, listener replacement, tunnel loss or certificate
rotation. Recheck the generation and approval before admission.

## State and failures

Discovery holds no lease. TCP policy skips the offer. Auto uses TCP for
an absent offer or a build without QUIC. With an offer, auto allows one
500 ms TLS probe. Only silence before any peer response permits a fresh
authenticated TCP connection. Forced QUIC fails on absence or timeout.
Malformed offers, invalid certificates, responses followed by timeout,
authentication failures and unknown errors always stop.

Both endpoints start Quinn's RTT estimate at 40 ms. Before an RTT
sample, this schedules handshake recovery about 120 ms and 360 ms
after the first send, inside the same 500 ms probe. The default 333 ms
estimate would put the first recovery at about 999 ms. Retransmissions
stay on the same QUIC connection and precede the serial request.

Selection returns exactly one authenticated stream. Selection ends before
the first call to send the pinned serial request. Only direct serial with
close-on-gap is allowed. Use existing ready, connected, write, ACK, data,
control, configure, purge, ping and close frames. Reject any second stream.
A missing ready or partial request means the port may have opened. Never
reopen. Report unacknowledged writes as `delivery_unknown` on disconnect.
Cancel pending probes without opening a port and release leases on teardown.

## Closing

On a clean exit the client sends the existing v1 `close` frame and ends
the send stream with FIN. After an error it ends the stream without
appending another frame to a potentially incomplete message. The client
allows up to one second for the peer to acknowledge the stream through FIN
before closing the connection. This keeps QUIC loss recovery available
without replaying a serial operation. The final endpoint drain still has
a 100 ms bound.

An otherwise successful exit without that transport acknowledgement
returns `close_unconfirmed`. Earlier delivery errors take precedence.
The acknowledgement proves transport receipt only. The host retains the
serial lease through terminal restoration and close. Check fresh inventory
before reacquiring. Loss of the entire path or abrupt client death can
still leave a session until the existing 45-second idle limit.
