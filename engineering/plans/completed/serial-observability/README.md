# Remote serial observability

## Decision

Keep [opt-in connection reports](../../../protocol/serial-timing.md) and
the local regression tests. Each successful serial read still yields one
data event. Only traced bridge opens add an optional correlation ID.
Default requests, CLI output, stored receipts, timeouts and lease policy
stay unchanged. An unacknowledged write remains uncertain.

The forwarding experiment ended without a change to scheduling or batching.
The temporary source rewriter and performance drivers have been removed.
Physical testing and deployment are deferred. The local tests cannot
identify which remote network hop or host delayed an earlier reply.

## Local regression

Follow the [local test prerequisites](../../../../CONTRIBUTING.md).
Run these checks in order from the repository root.

```sh
cargo build --locked -j 1
cargo test --workspace --locked -j 1 serial::trace -- --test-threads=1
python3 -m unittest discover -s tests/interop -p test_latency.py
```

The Rust test runs the production forward loop with a Unix socket as
the serial device and a bounded duplex stream as the network. It delays
serial input, blocks a network write, and forces partial device writes.
It checks byte offsets, ACK order, ping, configuration, and close.
The TCP counter test covers missing samples and retransmission deltas.

The interop tests exercise the CLI with a slow PTY reader, a fragmented
network frame, and a lost ACK. They check TCP and RFC 2217 reconnects,
report matching, privacy, and behavior with tracing off or the directory
full. A delayed transfer must still deliver the expected bytes. A missing
ACK must yield `delivery_unknown` without replay.

## Verification

The original comparison accepted a TCP report with the next RFC 2217
session's server report when both opens reused a controller. The loopback
test now rejects this pair and accepts both correct pairs. Old digests
and missing IDs cannot establish a match. A separate server-only check
confirmed that missing and malformed IDs both leave the connection null.

On macOS ARM64 with Rust 1.100.1 and Python 3.13.17, all 585 tests passed
without skips. The total includes 186 workspace tests, 53 C6 example tests,
41 packaging tests, 72 lab tool tests, and 233 interop tests. Focused
runs are subsets of this total.

The offline probe source check, formatting, locked build, Clippy with
warnings denied, and Ruff passed. The ARM64 Linux musl target passed
`cargo check` only. No service was replaced and no hardware was exercised.

## Historical measurements

These results describe the earlier macOS ARM64 release builds before the
diagnostic cleanup. They do not measure the current build or a routed
connection. The original sources at `62d31714` matched `17d1c889` in
`src` and `tests/interop`. Each of five rounds ran the same four variants
in order on loopback with a synthetic serial port and a real PTY.

| Variant | Client SHA-256 prefix | Test server SHA-256 prefix | Behavior |
| --- | --- | --- | --- |
| base | `5db115f7e22e293b` | `026d220c37eb1899` | Original |
| drain | `5db115f7e22e293b` | `452231badd9fe1cc` | Up to three extra ready reads within 8192 bytes |
| off | `5c332350864c7fe6` | `b20ea8ce32b1ae96` | Capture disabled |
| on | `5c332350864c7fe6` | `b20ea8ce32b1ae96` | Capture enabled at both ends |

[Per-run observations](runs.tsv) cover 300 single keys, 300 bursts of
sixteen 8-byte writes, and 512 blocks of 8192 bytes per run. Each variant
verified 5,560 transfers across five runs. The drain saved 186 events
and 6,972 wire bytes at the median, about 0.12% of data frame bytes.
Key p95 and throughput ranges overlapped. The evidence did not justify
changing forwarding. Capture increased median peak RSS by 368 KiB on
the client and 112 KiB on the synthetic server compared with capture off.

[Injected delays](stalls.tsv) and the [drain control](drain-stalls.tsv)
each preserved all 15 payloads despite completions beyond 250 ms.
A separate drain run exited with status 129 before producing results.
Its cause is unknown. Five later smoke checks passed after the driver
opened the PTY with `O_NOCTTY`. Neither set is part of the fixed matrix.

[Device pressure](pressure.tsv) and [network pressure](network.tsv)
record waits behind an outstanding write. Unsuffixed timing columns
in these two tables use milliseconds. A slow local reader can delay
the next network read. An arrival gap alone cannot locate the stall.
