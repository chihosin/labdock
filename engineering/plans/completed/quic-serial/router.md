# OpenWrt operator review and device qualification

This is the original run. See the [handshake fix and repeat qualification](probe.md)
for the later build.

On 2026-12-30 the operator approved the host, CLI and LuCI behavior and
a temporary test on the paired router with all three connected boards.
The run and recovery took place between 18:26 and 18:39 UTC+8, within
the approved hour. **Auto and recovery passed on the observed direct
path. Forced QUIC had intermittent startup failures.** Leave the feature
out of official builds and the host setting off. This test authorizes
neither permanent deployment nor a change of defaults.

## Scope and identity

- The original arm64 Mac client and OpenWrt service both reported
  `0.1.0-main.52471462811.1.g17d1c889f7d02642ffa712cb124c488054fa8342`.
  Their SHA-256 digests were
  `e309b882fb4f1f62da111663052d902fb9d6d4ebf5d1e2bfa5a0a8eac86e23cc`
  and `2bc37147b5583e9f5d2c02d887f67380ac87347c2f738827ebad3849e7ce0a50`.
- The private 0.1.0 [rehearsal](acceptance.md#q6-regression-and-distribution)
  used the exact [recorded](artifacts.tsv) macOS arm64 client, Linux
  arm64 ELF and OpenWrt archive with QUIC compiled in. An initial transfer
  stopped at 2,326,465 bytes. Verified each prefix before resuming, then
  checked the complete archive, extracted executable and installed files.
  The Mac installation stayed in place.
- GL-MT2500, OpenWrt 25.12.7, aarch64. The original service was running.
  Checked the client profile, owner revision, matching instance, three
  fresh strong USB identities, board names, groups and paths, no pending
  work, active leases or drain. Checked existing TCP and available UDP
  port 48200 on the tunnel. No changes to grants, firewall or routing.
  Tailscale reported direct connectivity with an IPv6 underlay and a
  1280-byte tunnel MTU. The CLI reported a version mismatch with its
  daemon. No observed peer relay or DERP samples. No induced impairment.
- A and B were ESP32-C6 development boards with SX1262. R was a FoBE
  Mesh Probe R2. Matched the strong identities to the earlier guarded
  Meshbus test records and successful programming receipts. The C6 image
  digest was `9f3e11a36e1c66fa5a32bb7ad5f85e14a848633d1d5eccf4251c5db9e7e19167`
  and R2 was `b7fca3c1c9e00790e090e7a9359b9bff4d777e5b67d76da6dd48a06e682cf3f2`.
  This identifies the prior artifacts by receipt. There was no flash
  readback. GetInfo confirmed the board and kernel 4.5.99, unchanged boot
  token per board and strictly increasing uptime through rollback.
  No programming, reset, debug operation, modem-line command or RF send.

## Live controls and compatibility

1. Ran the original client against the original service first. Saved all
   six installed files and the receipt. Used the package's `sh setup.sh`
   with its idle drain, procd lifecycle and rpcd refresh. Verified all
   six installed files. With no setting the new service advertised no
   offer and had no UDP listener. Auto used TCP. The old client still
   handled a real session with the new listener enabled.
2. Used `ubus call labdock status` and the revision-checked local
   `serial_transport` mutation. Enable took 346 ms. A disable during
   a QUIC session returned busy in 320 ms. The same session completed
   its calls. An explicit idle drain, stop and start of LabDock changed
   the instance, retained the enabled setting and reopened one listener.
3. Loaded the installed LuCI view in Chrome at 390 × 844. A controlled
   writable view and polling shim forwarded calls over SSH to the real
   router's ubus methods. Disable and enable took 526 and 344 ms including
   SSH. Refresh showed one TCP then one QUIC bridge. The switch locked
   during each session and unlocked on release. The instance stayed
   constant across toggles. One initial read and eight refreshes.
   This covers the page code and owner, excluding browser login, the
   HTTP path and live read-only ACL enforcement.
4. On R, loopback raw TCP and RFC 2217 each passed forced TCP, forced
   QUIC and auto. Both automatic selections used QUIC. Verified binary
   Echo, local banners, RFC 2217 accept before remote lease, 115200 baud
   acknowledgement and release. A separate three-board test held TCP,
   QUIC and auto together. The owner counted one TCP and two QUIC
   sessions. All 15 interleaved echoes passed and counts returned to zero.
5. A private harness module named `concurrent.py` initially shadowed
   Python's standard library on the first raw TCP check. The SDK import
   stopped before any UART traffic. Verified zero byte deltas and release,
   renamed the module and ran all six cases. This interruption is excluded
   from completed runs.

## Five rounds on physical devices

Ran `labdock --profile PROFILE bridge serial ID --baudrate 115200 --pty`
with `--transport tcp` and `--transport quic` in alternating order,
reversing board order each round. Auto runs omitted the flag. Used the
existing SDK ShellSession on A and B and SerialSession on R, 8N1.
The archived serial transport module SHA-256 was
`e1437224692623efe5082533b1738143f80dab681465c6882bf82078f7830236`.
Kept the existing six-second hardware benchmark deadline and the SDK's
internal deadlines. Each session bracketed the workload with GetInfo.
For 64 and 733 bytes, issued five sequences of Echo, GetState,
GetEffectiveConfig and GetStats. Compared returned Echo bytes, readiness,
configuration and zero radio packets sent. Checked identity and ownership
before and after each session.

| Series | Successful opens | Completed workload calls | Cold p50 / p95 ms | Reply p50 / p95 ms |
| --- | ---: | ---: | ---: | ---: |
| Forced TCP | 15/15 | 600/600 | 156.941 / 297.002 | 17.920 / 172.463 |
| Forced QUIC | 14/15 | 560/560 issued | 181.576 / 510.697 | 17.867 / 174.182 |
| Separate auto series, one sequence per size | 15/15 | 120/120 | 178.153 / 662.242 | 17.773 / 166.100 |

In round three the forced QUIC attempt on B received no datagram within
the 500 ms probe budget. Two additional fresh probes on B also timed out.
All three returned the explicit probe error without a banner, fallback,
trace of an established stream, UART counter change or remaining lease.
Forty planned calls were never issued. The two additional failures stay
outside the five-round denominator. Across those 17 attempts, 14 opened.
B also succeeded in rounds four and five. No serial request was replayed.

In the separate auto series, 12 chose QUIC and three reported `udp_silent`
and used TCP before the serial open, once on B and twice on R. Those
three cold times were 660–662 ms. This behavior matches the
[probe](../../../../src/quic/client.rs) and [selection policy](../../../../src/bridge/transport.rs).
Quinn reported 110 lost packets among 4,749 sent on the 14 established
QUIC sessions, with a median final RTT estimate of 13.831 ms. A router
UDP counter check found no receive buffer errors or socket drops.
Neither observation locates the lost probes. No timer changed.

The [timing table](router.tsv) keeps all successful opens in `match`.
The `paired` rows select the same board, round, method, request size and
index on both transports, excluding the one TCP block without a QUIC
counterpart. On 560 calls each, TCP and QUIC p50 were 18.463 and
17.867 ms. Their p95 values were 182.885 and 174.182 ms, with round
ranges of 164.616–197.504 and 168.004–194.887 ms. The ranking changed
between rounds. There is no consistent direct-path speedup here.

All 16 TCP and 12 QUIC paired calls at or above 250 ms were 733-byte
echoes. The largest gaps between nonempty SDK reads were 10.511 and
12.088 ms. These gaps exclude the initial wait. First and last measure
from exchange entry to the corresponding read, complete to SDK return,
and cold from process launch to the PTY banner. Percentiles use nearest
rank. Cold values exclude failed starts. The main controls and auto series
are separate from the matched rounds.

Across the controls, workloads, adapters, concurrent run and restoration,
65 completed sessions returned 1,533 validated responses including 130
GetInfo checks. All 58 candidate-client traces had distinct connection
IDs, closed cleanly and recorded zero reception gaps. ACKs matched write
events plus one baud control per RFC 2217 session. The seven original
client sessions used inventory and traffic deltas. The two view-only
opens and the interrupted harness run are outside these totals.

## Router resources and recovery

Before staging, the router reported 1,010,448 KiB RAM, 833,164 KiB
available, no swap, 481,420 KiB free in temporary storage and 7,061,388
KiB free on the overlay. These process snapshots use KiB and count live
file descriptors.

| Condition | RSS | Anonymous RSS | FDs | UDP listeners |
| --- | ---: | ---: | ---: | ---: |
| Original idle | 5,572 | 444 | 15 | 0 |
| Candidate off, idle | 6,176 | 416 | 15 | 0 |
| Three concurrent bridges | 7,368 | 776 | 24 | 1 |
| After their release | 7,180 | 588 | 16 | 1 |
| Original restored, idle | 5,560 | 432 | 15 | 0 |

During 67 samples covering 66.62 seconds of the first part of the
comparison the service consumed 456 user plus system clock ticks.
The lowest sampled available memory was 793,692 KiB. Sampling ended at
the first failed setup. The later concurrent reading is a separate
snapshot. The router exposed neither smaps nor smaps_rollup. The
[2 MiB incremental PSS check](acceptance.md#memory-review) and matched
CPU per byte measurements remain ARM64 Linux lab results. Three attached
boards cannot validate physical 16-session load.

After idle confirmation, disabled QUIC in 315 ms. Verified no UDP
listener and a fresh auto session on TCP with `no_offer`. Reinstalled
the original six files with the package installer and checked the
original receipt byte for byte. The service was running and enabled.
The original client completed all three boards again. The new client
against the restored service chose TCP with `no_offer`. Removed only the
test-created false setting, temporary staging directory and candidate
rollback copy after verification. All 566 persistent file names and
digests excluding the runtime lock matched the starting inventory.
Client pairing, address and server name matched. The three devices were
fresh and idle with zero pending work, no retained leases and no UDP
listener. Raw inventories, traces and host details remain private.
