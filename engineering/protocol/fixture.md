# Synthetic transport

The development service requires `serve --fixture-only` and a loopback
address. All published paths are synthetic. First request v1 list.
Check the selected feature and instance on every connection. No upgrade
fallback exists.

| Feature | Request purpose | After the v1 upgraded reply |
| --- | --- | --- |
| v2_echo | echo | Framed binary echo |
| fixture_raw | raw | Raw TCP echo until EOF |
| serial_close_on_gap | v1 serial operation | Synthetic ACK then data |

Send a v1 object with `op=upgrade`, `version=2`, `expected_instance_id`
and `purpose`. For raw and echo only the optional controller is allowed in addition to
those fields and v. The reply contains the version, purpose, instance_id,
and event upgraded. A mismatch or unsupported request terminates v1.

In echo mode use network byte order. Prefix the 12-byte header and
payload with their combined u32 length. The header consists of a type
byte, three zero bytes and a u64 ID. Start above zero and increase
strictly on the connection. Data uses type 1 with 1 to 49152 bytes.
Types 2 and 3 carry no bytes and mean ping and close. Each response
echoes the whole validated frame. A close echo ends the connection.
Invalid input closes immediately, which can produce TCP reset when
unread payload remains. The incoming deadline is 45 seconds per frame.
The drain deadline is 15 seconds. Never retry an uncertain operation.
The echo extension does not authorize device access or job submission.

## Debug fixture

A v1 list advertises `fixture_debug` and `fixture_rsp`. Native mode
upgrades with purpose `fixture_debug`, controller, interface
`probe-fixture` and one synthetic target. Choose `fixture-arm`,
`fixture-c3`, `fixture-c6` or `fixture-s3`. Only the last reports
two independent instruction counters. They model ownership and stop
generations. They do not emulate the physical instruction sets.
The reply pins session, cores and initial stop. Every structured
stdin command supplies a positive, strictly increasing integer id.
The client inserts the session UUID. The TCP connection owns the lease.

Request type 4 and result type 5 carry up to 16384 bytes of JSON.
Use `id` as the u64 correlation value. A step needs the current stop
and a core index. One instruction advances the PC by two and increments
the selected counter. The PC starts at 8 and wraps after 2048 steps.
Only one synthetic hardware breakpoint is available. Repeating its
address succeeds. A different address fails without replacing the first.
Native `breakpoint` defaults to enabling the slot. Pass `enabled: false`
with the installed address to clear it. The synthetic RAM range starts at 0x20000000. Each byte equals its
address modulo 256. A normal request can read at most 4096 bytes.

A `read_bulk` request covers the full 65536 bytes. A supplied core
must exist even for a single-core target. A JSON id must match the frame id. Each type 6 response
carries a u32 offset followed by at most 49152 bytes. All responses
use the same request ID. The final type 5 result contains the length,
stop and SHA-256. The CLI verifies continuity and digest before printing.

The v1 debug bridge accepts only `fixture-arm`. Its RSP subset denies
memory and register writes, monitor commands, software breakpoints
and flash commands. The synthetic ARM register layout cannot qualify
R2, RISC-V or Xtensa.

## Upload fixture

Supply `--fixture-jobs NEW_DIRECTORY` at service startup to opt in.
Only the fixture service can publish `fixture_upload`. Do not submit real
firmware. The sink checks declared ranges, hashes and stored files. The
sink never programs hardware. Use explicit BIN addresses. The task
fingerprint uses the v1 canonical representation.

The v2 upgrade includes the v1 flash fields plus the expected instance
and purpose `fixture_upload`. A task connection uses correlation 1.
Type 7 carries a u16 file index, a u64 offset and 1 to 49152 raw bytes.
Type 8 commits with no payload. Type 9 carries a JSON result. A lost
acknowledgement leaves the receipt for a read-only job query. The
`task_wait` feature permits one bounded `wait_ms` of up to 5000 per
query. Clients of older services use ordinary queries. A fresh process
does not inherit old tasks or reuse an existing staging directory.


## Synthetic ownership and shutdown

The service pairs serial-30 and probe-fixture on one synthetic board.
A lease on either excludes another lease on both until release, even
with a matching controller. Other serial IDs remain independent. A stale
instance or identity prevents admission. Payload rates are byte deltas
between inventory samples at least one second apart.

SIGUSR1 freezes admission and preserves list and job queries. SIGUSR2
injects a serial gap and ends the affected streams. SIGINT and SIGTERM
end connections and drain accepted synthetic jobs. There is no durable
service history. Eight concurrent pending long polls fit alongside
sixteen stream permits, leaving four connections for short queries.
Read fixture_waiters in list to check polling.
The service counter open_attempts counts synthetic claims. It cannot
prove the absence of operating system device calls.
