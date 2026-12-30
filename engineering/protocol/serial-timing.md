# Locate a serial bridge stall

## Capture a connection

Capture is off by default. Set `LABDOCK_SERIAL_TRACE` to a private directory
in each process you want to observe. A client cannot enable tracing on the
service. Try the loopback fixture in two terminals.

1. Start the fixture in one terminal. Keep the printed endpoint.

   ```sh
   server_dir=$(mktemp -d)
   echo "$server_dir"
   LABDOCK_SERIAL_TRACE="$server_dir" target/debug/labdock serve --fixture-only --bind 127.0.0.1:0 --no-tui
   ```

2. Set `endpoint` to that endpoint in the other terminal. Run the bridge
   and use its PTY as usual.

   ```sh
   client_dir=$(mktemp -d)
   echo "$client_dir"
   LABDOCK_SERIAL_TRACE="$client_dir" target/debug/labdock --endpoint "$endpoint" bridge serial serial-00 --pty
   ```

3. End the bridge normally. Allow the service to finish the connection.
   Use the files in the two directories. Omit the variable to disable capture.
   For TCP, omit `--pty`. For RFC 2217, replace it with `--rfc2217`.

4. Set `server_dir` to the directory printed by the first terminal.
   Compare the server and client reports for that connection. For a TCP
   or RFC 2217 bridge, use `tcp-0.json` or `rfc2217-0.json` in place of
   `pty-0.json`.

   ```sh
   python3 tools/lab/latency/compare.py "$server_dir/server-0.json" "$client_dir/pty-0.json"
   ```

On a device host, use only an approved service start and the existing
authentication and lease policy. Tracing covers direct serial streams.
A fixture reports `fixture_echo` in place of a UART read. The shared console
and debug bridge are outside this capture. The connection report is separate
from stdout, the byte stream, and stored receipts.

## Read the evidence

Match `connection` first. A bridge with tracing enabled adds a fresh random
UUIDv4 as `trace_id` to each v1 serial open, even with a fixed controller.
Both reports use this value as `connection`. It grants no access and never
enters the serial payload. Without client tracing the request is unchanged.
The service records a null connection for a missing or invalid ID.
The comparison tool rejects unmatched IDs and older controller digests.
Inspect those reports individually.

`side` identifies the local adapter or server. `transport` identifies the
remote TCP or QUIC connection. The bridge records `requested`, `fallback`,
and `setup`. Setup separates TCP inventory, channel selection including
authentication, and the serial request through connected state. Durations
are in microseconds and exclude waiting for an RFC 2217 client.
For QUIC the last sample includes RTT in microseconds, sent packets,
and lost packets. TCP samples stay empty. Null or missing fields mean
unavailable. Reports written before the extension describe TCP sessions.
See the [v1 extension](serial-quic-v1.md).

Each process numbers captures with `generation`. These numbers are local.
File slots identify neither time nor generation. A new open starts
new offsets, even after a gap. A successful transfer in the next generation
is evidence of recovery. A previous unacknowledged write remains uncertain.

The comparison prints one row per retained direction and payload end
offset. Missing fields mean missing evidence. Inspect `recent` and
`windows[].events` for partial writes and individual reads. Each `us` is a
monotonic timestamp relative to the local capture. Compare elapsed times
within each report. Never subtract timestamps across hosts.

| Field or stage | Interpretation |
| --- | --- |
| `rx` | Serial port to bridge consumer |
| `tx` | Bridge consumer to serial port |
| `offset` | Cumulative payload bytes observed at this stage's endpoint. A payload event covers `[offset - len, offset)`. Network and control points carry the latest payload offset. |
| `serial_ready`, `serial_read` | The runtime entered the ready callback, then the read returned bytes. A stale readiness notification can produce no read. USB, driver, and scheduling delays can precede the callback. |
| `data_frame`, `network_write`, `network_written` | The sender built the data event, encoded it, then submitted the encoded frame to the local kernel. |
| `network_read`, `data_frame`, `data_ready` | The receiver read network bytes, parsed a complete frame, then decoded its payload. Reads include the length prefix and can split a frame. |
| `local_write`, `local_written` | Output started and completed on the PTY or local socket. The consumer can read later. TCP can buffer data before accept. RFC 2217 can expand escaped bytes. |
| `local_delivery_incomplete` | Output stopped with a local suffix outstanding. Compare cumulative RX `bytes` and `accepted_bytes` for PTY or raw TCP. |
| `close_acknowledged`, `close_unconfirmed` | Client-side QUIC stream receipt through FIN, or failure to confirm it. Verify ownership separately. |
| `tty_closing`, `tty_close_failed`, `lease_released` | Physical host scheduled its close worker, observed an error if present, and observed worker completion after the serial lease dropped. A concurrent probe can still own the device. |
| `local_read`, `write_built`, `write_frame`, `write_ready` | Local input, logical write payload, write frame, and decoded server request |
| `serial_write`, `serial_partial`, `serial_written` | Serial write start, short write, and complete submission to the driver. `accepted` counts actual local output bytes, including partial progress. |
| `ack_frame`, `ack` | A protocol ACK and its match to a pending request. Numeric `id` ties a write to its ACK. String IDs are omitted. An ACK gives no proof of application processing. |
| `wait_us` | Time since the previous payload or network read in that direction, elapsed write time, or ACK wait. The first observation has zero interval. PTY and TCP track ACK time from enqueue. RFC 2217 starts after network submission. |
| `outcome` | Local close, disconnect, gap, `local_delivery_incomplete`, `close_unconfirmed`, `tty_close_failed` or `delivery_unknown`. Check `reception_gaps` and individual stages even when the final outcome is uncertain. |

### Interpret a delayed reply

Check the same payload offset on both sides. A blocked local writer can
prevent the bridge from reading the next event.

| Observation | Where to look |
| --- | --- |
| Long `local_write_us` before the next read gap | The local PTY or socket consumer and the client write loop |
| Long `input_gap_us` | The device, USB, driver, or server scheduling before the serial read |
| Long `network_write_us` | The sender waiting to submit a frame to its kernel. Check the send queue and TCP samples. |
| Long `arrival_gap_us` with prompt input and writes | Transport, the receiving kernel, or client scheduling. A retransmission cannot identify a faulty hop. |
| Long `ack_us` on the request | Match the write ID and check `serial_write_us` before attributing the wait to the return path. |

An idle period can also produce a large gap. A read block does not identify
a physical serial burst or a TCP segment. A completed local write cannot
confirm that the consumer processed the reply.

## Bounds and TCP units

The report retains the last 128 events and 128 TCP samples. Up to four
windows preserve 32 earlier events and up to 24 events starting at the
trigger. A wait of at least 40 ms, a reception gap, or an increase in a sampled
cumulative retransmission counter can start a window.
Triggers within 40 ms share one window. Idle intervals count too.
`resumed_after_gap` counts payload intervals of at least 40 ms.
Only `reception_gaps` records an explicit break in continuity.
Queue maxima count outstanding requests, pre-accept bytes, and queued
Telnet parts separately.

Each window retains up to 160 TCP samples including available history and
up to 300 ms after the trigger. The nominal period is 10 ms. Use actual
timestamps and `max_sample_gap_us` to bound sample spacing. The `tcp_peaks` fields
retain sampled queue, unacknowledged segment, timeout, and retransmission
maxima across the connection. Short spikes can fall between samples.
The same executor drives sampling and forwarding.

- Linux reports smoothed RTT and retransmission timeout in microseconds,
  queued bytes, unacknowledged segments, cumulative retransmitted segments,
  the current consecutive timeout count, and the backoff exponent.
- macOS reports smoothed RTT and retransmission timeout at millisecond
  resolution, converted to microseconds. The send buffer includes in-flight
  bytes. Retransmitted bytes are cumulative.
- A null value means unavailable. Counters apply to this TCP socket.
  They cannot identify a lost packet or separate a delayed ACK from data loss.

A background worker writes a private file on connection exit. Capture keeps
at most 32 active or pending reports per process and 32 files per side per
directory. It never replaces a file. Use a fresh directory after exhausting
the slots. A missing directory, write failure, abrupt exit, or exhausted
budget can leave a missing or incomplete report. Keep the reports private.
