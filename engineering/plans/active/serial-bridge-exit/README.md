# Serial bridge exit and lease recovery

2026-12-30 UTC. Local regressions passed on the working tree based on
`0ee81fa08b7673a0bf15af6dac7fb2a620ab7536`. A short physical check also passed.
The existing staged version and documentation edits were left intact.
Both local endpoints used 0.2.0 debug builds with Rust 1.100.1. No
installation, firmware, service configuration, SDK deadline or receipt
changes were made.

## What failed

The retained evidence covered 89 QUIC sessions with no fallback. The
three indexes and seven exceptional client traces matched their digests.
The original client was main build 52735952383.1 at the base revision.
The original host version and host-side close timing are unknown.

1. Six unread replies ended in a partial PTY write, then a write error
   15.001–15.003 seconds later. The bridge itself kept the slave open.
   Even a real last-consumer close could not wake the master as a hangup.
   Both the buffered and live output paths awaited the entire write inside
   the event loop, outside signal selection. With the original client,
   a loopback TCP peer and a 49,152-byte reply, the two new PTY regressions
   measured 15.005 s after consumer close and 15.009 s after SIGTERM.
   The slow-reader control passed. This failure is independent of QUIC.
2. One fully read session exited 0 with 9,684 of 9,684 RX bytes accepted.
   Matching inventory snapshots showed the same session connected at
   +27.628 and +34.021 s. First idle was sampled at +48.756 s and confirmed
   at +48.827 s. File times only bracket release. A private UDP relay
   reproduced a mechanism that can cause this symptom. After a verified
   echo it lost the first outbound datagram at teardown. With the original
   connection close and 100 ms endpoint drain, the fixture still held
   the lease two seconds after client exit. No host evidence identifies
   which event caused the field delay.

## Behavior and tests

- The [PTY](../../../../src/bridge/pty.rs) releases its bootstrap slave
  after the first local input. Passive readers can still receive early
  bytes and need explicit stop. [Output](../../../../src/bridge.rs)
  keeps one bounded write alive until completion, timeout or stop.
  Local interruption reports `local_delivery_incomplete`. Pending serial
  ACKs retain priority as `delivery_unknown`. The slow-reader test verified
  all 49,152 bytes in order. A three-byte duplex queue exercises cancellation
  while flushing data buffered before local accept.
- The [QUIC close](../../../protocol/serial-quic-v1.md#closing) uses the
  existing stream and a bounded wait for FIN acknowledgement. Recovery
  of a lost datagram is internal to QUIC. No application request is
  replayed. Loss of the first datagram and an 80 ms delay both passed.
  Blocking all outbound datagrams left the lease held and close unconfirmed.
  A transport ACK cannot certify terminal restoration. Use the new
  [trace stages](../../../protocol/serial-timing.md#read-the-evidence)
  and fresh inventory for that check.
- In a separate paired macOS PTY run, each transport had five consumer
  closures and five SIGTERMs during unread output. Each accepted 1,022
  of 1,024 new bytes locally and exited 1 with the incomplete result.
  QUIC took at most 146.582 ms to exit, TCP 4.664 ms. All 20 returned
  idle and delivered a fresh distinct echo, within 76.736 ms of exit.
- SIGKILL after a complete echo left QUIC busy through +44.945 s. First
  idle was +45.465 s, followed by a new echo 19 ms later. A second
  interface worked during that interval. TCP was idle at the first
  +0.586 s check. The slow-close test keeps ownership until the worker
  finishes, allows another device, and the stale-token test protects
  the new owner even with the same controller.

## Repeat locally

Use the prepared dependencies from [Contributing](../../../../CONTRIBUTING.md)
and run each command separately. The original client can be selected with
`LABDOCK_BIN` for the PTY tests. To reproduce the loss baseline on a
disposable copy, keep the new relay test and replace the client finish
step with the original direct connection close and endpoint drain.

```sh
export PYTHONPATH=tests/interop:tools/lab
cargo build --locked --features quic
python3 -m unittest test_latency.SerialTiming.test_pty_consumer_leaves_during_write test_latency.SerialTiming.test_pty_terminated_during_write test_latency.SerialTiming.test_slow_pty_reader
cargo test --locked --features quic close_survives_lost_datagram -- --test-threads=1
cargo test --locked --workspace --features quic -- --test-threads=1
cargo clippy --workspace --locked --all-targets --features quic -- -D warnings
python3 -m unittest test_latency test_quic test_stream test_controls test_bridge_ready
python3 tools/lab/latency/bridge_exit.py --trace
python3 tools/lab/latency/bridge_exit.py --interval 0 --delay 0
python3 tools/lab/latency/bridge_exit.py --transport tcp --interval 0 --delay 0
```

The [runner](../../../../tools/lab/latency/bridge_exit.py) uses a paired
loopback fixture and a fresh PTY per bridge. It checks instance, controller,
active transport, pending work, session counts, exact bytes and open
attempts. Traced runs also match both reports by connection and check
host generation. For a second PTY, prepare the disposable
[adapter](../../../../tools/lab/latency/README.md#build-the-synthetic-host),
set `LABDOCK_BIN` to the product client and `LABDOCK_TEST_ADAPTER` to the
test host. Run with `--two-ptys --trace --interval 0 --delay 0`. The host
opens the second slave for each lease and runs the real serial forwarder.
A test thread echoes bytes on its master. This exercises forwarding and
file closure without physical binding or USB driver restoration.

## Local measurements

Each row covers 100 consecutive close and reopen cycles. Each connection
completed 102 unique 64-byte echoes, then closed the last slave without
a signal. A final connection verified the last reopen. The paced run
waited 8 ms between calls and 550 ms after process exit before the first
status query. All other rows queried immediately without call pacing.
Each cell shows p50 / p95 / maximum in ms by nearest rank. Exit starts at
local tool close. Idle is the first successful status observation. The
final column includes opening a new process and reading the fresh reply.

| Fixture | Exit | Exit to idle | Idle to echo | Exit to echo |
| --- | --- | --- | --- | --- |
| macOS QUIC, paced | 134.019 / 142.183 / 143.959 | 584.860 / 587.454 / 588.607 | 35.831 / 37.283 / 49.298 | 620.491 / 623.998 / 630.879 |
| macOS QUIC | 88.629 / 141.119 / 141.603 | 13.055 / 18.505 / 19.724 | 22.107 / 28.298 / 45.012 | 35.140 / 46.713 / 62.963 |
| macOS QUIC, original host binary | 88.627 / 140.654 / 141.378 | 11.470 / 16.443 / 27.004 | 19.145 / 26.052 / 29.412 | 30.560 / 42.394 / 53.487 |
| macOS QUIC, trace off | 139.549 / 141.351 / 141.568 | 15.389 / 19.605 / 23.359 | 25.335 / 29.289 / 43.207 | 41.202 / 50.311 / 61.323 |
| macOS TCP, trace off | 1.532 / 1.543 / 1.573 | 9.011 / 10.096 / 11.747 | 8.142 / 8.929 / 21.387 | 17.162 / 18.786 / 30.949 |
| Linux QUIC | 114.367 / 114.975 / 117.100 | 13.462 / 16.043 / 17.621 | 29.014 / 31.963 / 33.842 | 43.203 / 47.012 / 50.608 |
| Linux QUIC, two PTYs | 114.341 / 115.751 / 117.082 | 11.036 / 12.867 / 16.242 | 27.215 / 29.874 / 33.489 | 38.293 / 42.348 / 49.731 |
| Linux TCP | 1.149 / 1.172 / 1.201 | 5.067 / 5.304 / 5.742 | 4.480 / 4.764 / 5.665 | 9.531 / 10.085 / 10.889 |

Zero of 800 measured cycles exceeded two seconds. No unexpected open,
stale byte, residual active session or pending task appeared. Host file
descriptor and thread counts matched at first and last idle in every
row. The paced run had 15 descriptors and 3 threads, the two-PTY run
14 and 3. These checks cover observable resources. They do not enumerate
individual runtime futures. The 64-byte traffic is synthetic and does
not execute SDK methods.

Both ARM64 macOS and ARM64 Linux ran the product CLI. Linux was cross-built
for musl and executed in a network-isolated container. The macOS Rust
suite passed 198 tests with QUIC and 188 without, including integration
tests. Formatting and Clippy passed for the tested source. The five
targeted Python suites passed 40 tests on each platform with QUIC. The
controlled Chromium check was skipped. Without QUIC, the macOS latency,
transport and stream suites passed 28 with three QUIC-only skips and the
same Chromium skip.

| Tested artifact | SHA-256 |
| --- | --- |
| Original macOS client and compatibility fixture host | `09b2debd92cf808a904d1f1de196835dff506632e9014114feeff5947c462249` |
| macOS candidate | `dc2e270844cf7d7835b6c85991462dac6e47ddb2940fae5d6970dce0c4a6b9a1` |
| Linux candidate | `78997d8370a0c4e0f48eb1841af4dcfad500e1cfbfbfcef097dcfebfe63f8b2a` |
| Disposable Linux adapter | `d41325a2b2f0faeda988cf05da2f4b26f7eb9c406ada45eaf7683681884b951a` |

## Authorized quick hardware check

2026-12-30 UTC. Used the macOS candidate above with the existing paired
host, 115200 baud and the original SDK framing and deadlines. Only read
queries and fresh Echo calls were authorized. The host inventory did
not expose the running server build. The instance and strong identities
matched the retained records. A and B used Shell framing, R used HDLC.
All 17 bridges used forced QUIC without fallback, acknowledged the
stream close and exited without a signal. Every serial write had a
matching ACK and every first post-exit inventory check found the
interface idle. These timings include management latency. They bound
release from above and do not measure driver restoration directly.

All three boards exited cleanly after an eight-byte prefix and after
a first fragment. Full unread Echo requests used 733 bytes with heavy
escaping. At the original 120 ms post-flush delay only A showed a
partial local write. B and R exited 0 with all bytes observed so far
accepted by the PTY. These two trials did not exercise the blocked
writer. Their initial coverage assertions failed. After idle checks,
each had one additional independent Echo with a new ID and payload.
The consumer closed after observing 1,022 queued bytes plus 55 ms.
All three confirmed partial writes ended with exit 1 and
`local_delivery_incomplete`. No interrupted request was replayed.

| Board | Complete calls | Unaccepted bytes in bridge trace | Partial write to interruption (ms) | Tool close to exit (ms) | Exit to first idle (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| A | 27 | 1 | 31.490 | 149.846 | 423.667 |
| B | 29 | 6 | 62.193 | 149.524 | 223.361 |
| R | 29 | 4 | 65.831 | 146.378 | 223.310 |

Each subsequent normal session fully read its traffic and closed with
exit 0. Reopened exclusively after observing idle and verified a fresh
64-byte Echo with zero startup bytes on all three normal reopens.

| Board | Normal exit (ms) | Exit to idle (ms) | Idle to new Echo (ms) | Exit to new Echo (ms) |
| --- | ---: | ---: | ---: | ---: |
| A | 151.784 | 227.090 | 1562.556 | 1789.646 |
| B | 155.450 | 231.430 | 725.643 | 957.073 |
| R | 154.716 | 477.408 | 933.210 | 1410.618 |

The 85 successful calls include 20 byte-exact Echoes and 65 read-only
queries. Eleven deliberate interruptions are excluded. The SDK matched
one reply per completed call. Startup cleanup after the standard 230 ms
settling time found 1 byte on B and 64 and 14 bytes on R in other
sessions. Their origin is unknown. No startup data was counted as a
reply. Boot markers matched the earlier guarded run, uptime advanced,
roles were unchanged and the reported radio transmit counts stayed zero.
Final inventory confirmed all three fresh, online, idle and without
pending work.

This short check cannot resolve the historical single long-busy event
or establish its recurrence rate. Repeated interruption campaigns,
107 recovery checks per board, the 900 and 600 call suites and the
30-minute soak were outside this authorization. No remote software
or configuration was changed.
