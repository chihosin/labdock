# Physical service protocol subset

Restrict loopback access to
a trusted host. Restrict tailnet access to approved nodes. Controller
names are display and lease metadata. The service never accepts a path
to a device, firmware file or executable on the host over this protocol.

## Admission and inventory

Start each connection with a four-byte big-endian byte count and a UTF-8
JSON object with integer v equal to 1. Reject frames over 262144 bytes.
On a paired listener complete [authentication](#dashboard-management) first.
Use op list to read instance_id, features, draining and interfaces. A
physical service reports fixture_only false. Optional include_tasks true
requests up to 100 recent task summaries. Each has an ID, interface, state,
creation and finish times, target, byte count, programming outcome,
verification, message and fixture flag where known. Missing results are
unknown. Read the receipt for recovery. No task summary proves boot.
A granted probe and its serial parent share group_id. A paused group
is absent from the ordinary list and rejects new leases.

When known, `usb_path` describes the current bus and downstream ports in
`bus-port.port` notation. It is a location hint and can change on replug.
Recognized composite devices advertise `usb_functions` such as
`["CDC", "CMSIS-DAP"]` or `["CDC", "JTAG"]` even when only serial is
published. Group a probe with its serial parent by `group_id`. Use the
actual interface ID and its advertised capabilities for each operation.
Neither the USB route nor the function list authorizes a lease.

In `mode=auto` (default), USB notifications trigger a rescan after 200 ms.
A five-second timer covers delayed driver binding and unavailable notification
providers. Inventory and serial requests also reconcile the kernel inventory. Discovery reads metadata only. Ports with unique USB serial
numbers use their model, interface, channel and serial number. Existing
board IDs are preserved. Missing, zeroed or repeated serial numbers use
the USB location and `identity_scope=attachment`. Their expected_identity
includes an attachment generation. Resolve these ports afresh after a
replug. The serial client may pin this identity for one attachment.
The CLI refuses `--follow` for attachment identities before opening a TTY.
Debug and programming require a strong identity. Both publication modes
accept a private grants file. A matching pending marker blocks admission
even if the board now appears as a generic adapter with the same USB family
and serial digest.

Use the identity and canonical ID together. Require one match.
Use a unique alias or an exact ID. Ambiguity includes offline owners.
The CLI resolves a debug or programming alias once and pins the published
ID. Select a granted probe for debug and the serial row for programming.
A profile can supply endpoint, interface and target. Explicit arguments
override it. The CLI accepts nrf54l for physical nrf54l15 operations.
Fixture target names and task fingerprints keep their original spelling. A bridge binds both expected_instance_id and expected_identity
from the initial lookup. On any error read the code from event error.
Close after an unrecognized event or incomplete frame.

## Serial

Request op serial with interface, controller, settings and close_on_gap.
Wait for ready and state connected. Data messages contain standard Base64.
Write with op write, a unique id and data. The host acknowledges that id
after the complete write. For v1 compatibility the Python pipe can omit
the ID and receives an ACK with a null ID. Such ACKs cannot distinguish
outstanding writes. A lost ACK is an uncertain delivery. Do not
replay. Ping expects pong. A gap, EOF or invalid event ends the stream.
Discard binary bridge state. Only a read-only monitor may reconnect after
an explicit gap and fresh strong identification on the same instance.

The raw TCP bridge monitors the remote session while awaiting a local client.
It retains up to 64 KiB of incoming bytes in order. A gap, disconnect or
overflow ends the bridge before a client can consume a partial stream.

The console writes a transcript only with `--log PATH`. Use a private
regular file owned by the caller. The CLI takes an exclusive advisory
lock. `--log-limit BYTES` counts existing contents and defaults to 64 MiB,
about 12 minutes of continuous 921600 baud 8N1 traffic. If the next frame
would exceed the quota, the command reports an incomplete capture and
exits unsuccessfully. The file retains earlier bytes. Keep captures away
from staging storage and remove them when no longer needed.

### Shared serial console

Check inventory feature `shared_console`. An active row keeps
`operation=serial` even if no participant owns input. Its `console`
object gives the opaque session UUID, writer epoch, display name or
null writer, observer count, pending requester and request UUID, and
the settings reported at open. All paired clients follow the same
rules. The host binds input to one live connection. Neither a client
name nor a controller label proves ownership.

Send a v1 serial request with `expected_instance_id`, `expected_identity`,
`close_on_gap=true` and `console` set to `monitor`, `watch` or `interactive`.
Pass the exact inventory `session` UUID when joining and empty settings.
For a new session pass null and the requested framing. Watch may only
join. Monitor starts without input. Interactive requires input to be
free. No line initialization, 1200 baud, hardware flow control or
programming handoff grant is supported on this path.

After ready and connected, expect a `console` event with the fields above
and connection-specific `can_write` and `requested` flags. Each change
broadcasts a new event. Attach `session` and `epoch` to every operation
except ping and close. Use `op=writer` and one action per request.

- `request` claims free input or asks the current writer. Only one
  request may wait. `cancel` withdraws it. Requests expire after 30 s.
- `accept` or `deny` requires the writer and matching `request_id`.
  `release` clears ownership and any pending request. A disconnected
  writer releases input without promoting another participant.
- Changing writer increments the epoch. Pending device operations
  exclude transfers. Only the writer may submit write, control or
  DTR/RTS configure frames with IDs. Apply the existing debug exclusions.
  A `denied` event rejects the operation and keeps the console alive.

Live data events carry only new device RX. Hosts advertising
`console_replay` also retain the last 16 KiB of device output in a
per-session memory buffer, discarded on session end. An explicit
`replay=true` on a watch request returns one snapshot immediately
after the first console event, before any newer data frames. An attached
participant can request a fresh snapshot with `op=replay` and the
session UUID. Each `history` event carries Base64 `data` and a boolean
`truncated`. A snapshot may start mid-line or mid-codepoint. Never
interpret it as live data, a write acknowledgement or a shell command.
No serial input is retained unless echoed by the device. Count traffic once.
A saturated 32-frame client queue drops that client. Treat a gap,
socket loss or missed acknowledgement as a discontinuity and never
replay input. Final detach releases the serial lease subject to the
existing JTAG hold. Every reopened port starts a separate session.

The shared CLI and Dashboard can resume **observation** after a host
`waiting` event with `reception_gap=true` and `reason="device lost"`.
The fixture uses `fixture disconnected`. A reset pulse interrupted by loss
of the binding can also report `identity` before the ACK. Report uncertain
delivery in that case. Never repeat the control sequence. A generic
subscriber eviction, network EOF, overrun, or unacknowledged data write
ends the client session.

Re-list every 250 ms for at most 15 seconds, subject to the original
duration. Require the original instance, exact interface ID, strong
identity and fresh online inventory. Ignore alias and TTY changes.
Only a monitor or an interactive opener can create a new session, always
as a monitor with the previous framing and no explicit DTR or RTS.
Watch can only join. Join only a matching new session with the same
framing. Discard queued input, old writer state and history, and never
reissue replay. JSON consumers see a gap followed on recovery by a fresh
connected state and a console event with `can_write=false`. Raw capture
has no gap markers. No client can recover RX during an unplug.

### Automatic USB serial publication

Acquire the lease, verify the current identity, then open and validate
the device node. An unsupported modem-status ioctl on a generic TTY
does not prevent use. The host restores termios before releasing the
port. Opening hardware can affect DTR or RTS even for a read-only client.

Automatic mode on OpenWrt, Linux and macOS defaults to 115200 8N1. It accepts 8N1 or 8E1
at 1200, 2400, 4800, 9600, 19200, 38400, 57600, 115200, 230400, 460800,
921600 and 2000000 baud subject to driver support and readback. Avoid
1200 baud on boards where it triggers bootloader entry. The host rejects unconfirmed settings.

### Flow control and loss

Use `--rtscts` or set `rtscts=true` to request hardware flow control.
It requires driver readback. Close that session before manually driving
modem lines or using an ESP action. RFC 2217 SET-CONTROL values 1 and 3
select no flow control and hardware flow control respectively. Driver
acceptance alone cannot verify wiring. When overrun counters are available,
the host checks them once per second. A change or loss of those counters
ends the session with a reception gap. Unavailable counters leave physical
overrun detection unverified. A normal console exit half-closes its socket
and waits up to three seconds for the host to finish closing.

### ESP serial control

The three hosts advertise `serial_control`. Discovery and publication never
open the port. Ordinary serial connections do not request a reset. A driver
can change DTR/RTS on open or close, even with a passive monitor.

For a physical interface, pin `expected_identity` and `expected_instance_id`
from the same inventory on the v1 serial request. Under that exclusive lease,
set boolean `dtr` and/or `rts` at open or via `configure`. True means asserted.
A missing output retains its state. The connected state and line-change ACK
include the driver readback in `settings`. Unsupported line ioctls fail
explicit controls. When an explicitly controlled session ends, the service
attempts to deassert both lines and restore termios before releasing the lease.

Send an operation with an ID on the connected stream, for example
`{"v":1,"op":"control","id":1,"control":{"action":"bootloader","wiring":"auto"}}`.
The host executes the complete sequence locally. The ACK carries
`control.action`, resolved `control.wiring` and `control.settings`. A fixture
adds `control.simulated=true`. Check the application marker or ROM response
independently. A lost ACK leaves the outcome unknown. Never replay on reconnect.

- `serial ID --reset` resets once before monitoring. `--action reset` and
  `--action bootloader` exit after the ACK unless given a capture duration.
  Entry alone sends no ROM commands. Managed programming and `rom-reset`
  remain separate operations with their own grants and verification.
- `--wiring auto` chooses native USB Serial/JTAG for Espressif 303a:1001
  and UART for other adapters. Verify the MCU and the EN/BOOT connections
  before use. Override with `native` or `uart` for known wiring. See
  [Espressif reset sequences](https://github.com/espressif/esptool/blob/v4.9.0/esptool/reset.py).
- Use `--dtr` or `--no-dtr` and `--rts` or `--no-rts` to set initial lines.
  Do not combine these settings with an ESP action or `--follow`.
  In an interactive terminal press Ctrl+T then R for reset, P for download,
  D/d to assert/deassert DTR or S/s for RTS. Ctrl+T twice sends Ctrl+T.
  Ctrl+] exits. Follow and programming handoff monitors are read-only.
- PTY and raw TCP carry bytes. `bridge serial ID --rfc2217` prints a loopback
  URL for one pySerial client and waits up to 60 seconds before giving up.
  The bridge forwards binary data, baud, 8N1/8E1, DTR/RTS and buffer purge
  using a [subset of RFC 2217](https://www.rfc-editor.org/rfc/rfc2217.html).
  The client may toggle lines on connect. USB descriptors are not forwarded.
  For deterministic timing use the built-in actions. A tool that changes
  each line separately incurs a network round trip per operation.
  `purge` on the serial stream takes a numeric ID and `buffers` equal to 1
  (input), 2 (output) or 3 (both). Its ACK covers the host TTY queue only.
  Bytes already delivered to the network may still arrive.

### Ending a byte bridge

The PTY is ready to receive data before a tool opens the printed path.
The first input from the tool establishes attachment. Closing the last
external slave then ends this bridge. A passive reader that never writes
cannot establish attachment this way. Send SIGTERM or SIGINT to the
bridge to stop it explicitly, including before the first input.

If a PTY or raw TCP output stalls, the bridge keeps its position in the
current write for up to 15 seconds. A stop during that write, a failed
local delivery or a stop with buffered output exits nonzero with
`local_delivery_incomplete`. Accepted bytes describe the local kernel
queue. Only the tool can confirm that it read the reply. An outstanding
serial write without an ACK takes precedence as `delivery_unknown`.
Never replay it automatically. Verify ownership is idle before opening
a new bridge, including after a [QUIC close](serial-quic-v1.md#closing).

### Optional R2 line profiles

In manual mode fixed publication defaults to 115200 8N1. The operator may pass
`--r2-line-settings "$SERIAL_ID"` alongside `--publish "$SERIAL_ID"`
after confirming the target wiring and approval for line changes.
The option applies to that R2 identity only. It also allows 460800,
921600 and 2000000 8N1 and 2400 8E1. C6 always retains the original
profile. Manual mode excludes 1200 baud.
The same pinned modem controls apply independently of framing.

For an opted-in R2, use settings at open or a v1 configure message with
id and settings. When changing parity include baudrate in the same
message. Missing fields retain the current profile. Stop writing and
wait for the transmitter to drain first. The service requires an empty
host output queue, matching modem flags, settings readback and fresh
device verification before ACK. On failure the session closes and the
host attempts to restore the original settings. An ACK confirms the
host configuration. Only a separate target exchange can establish the
actual UART behavior.

## Guarded debug

### Concurrent CDC and JTAG

Open ordinary CDC first. On a verified ESP board an independent JTAG
inspection or an eligible RISC-V operation can then acquire a separate
probe lease. Opening a new serial port while debugging can pulse modem
lines and is excluded. Handoff monitors, 1200 baud, hardware flow control,
explicit initial lines and sessions that already attempted a line change
or purge retain exclusive ownership. During a shared operation, the host
returns `busy` for configure, reset, bootloader and purge requests, and
excludes programming. If the serial client leaves first, the probe keeps
the validated TTY open until it releases the target.

For a bounded liveness check use a `riscv_debug` action with access
`{"target":"esp32c3","halt_only":true}` or the corresponding C6 target.
The native client immediately detaches. The host waits at most three seconds
for this decision, resumes on loss and reports the observed IDCODE.
The restricted operation excludes GDB, stepping, breakpoint programming,
RAM and register edits. Verify a fresh application marker separately.

### Interactive RISC-V framing

When `v2_riscv_debug` is advertised the CLI first sends a v1 upgrade
with version 2, purpose `riscv_debug` and expected_instance_id. Require
an exact upgraded reply with the same instance, version and purpose.
A failed upgrade ends the attempt. The first binary request carries
`debug_once` with action `interactive`. Each big-endian length covers
a kind byte (4 request, 5 response), three zero bytes, a u64 correlation
ID and a JSON frame of up to 48 KiB. Correlation starts at 1, increments
per request and must match in each reply. The inner v1 schema and
nonce, grant, core and stop checks remain mandatory.

In native CLI input, group up to 16 stopped operations and 65536 bytes
of reads and writes in one line. For example

```json
{"op":"batch","core":0,"stop":1,"operations":[{"op":"read","address":1070071808,"length":4},{"op":"step"}]}
```

The CLI prechecks every operation before dispatch. It accepts reads,
writes, register edits, breakpoints and steps within the active grant.
Each item gets its own reply and zero-based batch_index. The next item
uses the confirmed stop and nonce. Ctrl+C waits for an outstanding item
and cancels the remainder. A rejection stops the batch. An unconfirmed
item ends the session with the known completion count and no replay.

### Single actions

The v1 debug_once request includes interface, controller, target, action,
expected_identity, expected_instance_id and grant. The action must match
the sole advertised capability. A single inspect or step returns a
debug_result with released true only after cleanup and durable recording.

For the original C6 marker session action, the service emits stopped for core 0 with a grant,
instance_id, stop generation, nonce, pc, registers and ram. Answer with
exactly v, op, grant, nonce, stop and core. Only step at generation 1 or
detach at either generation is valid. No added fields. The server handles
one command per stop. Failure to confirm the result requires reconciliation.
The local RSP adapter uses the same commands. It never writes registers,
issues monitor commands or accepts arbitrary addresses from GDB.

## Managed programming

### Disjoint ESP images

An `esp_ranges` action names a target (`esp32c3`, `esp32c6` or `esp32s3`)
and an ordered `ranges` array. Each entry has `address`, `size`, `sha256`
and `previous_md5` with lowercase hexadecimal digests. Require 2 to 16
nonoverlapping whole-sector ranges in the first 4 MiB. The serial row
reports `program_ranges`. Repeat `--image` once per range in increasing
address order with complete data. The service checks the entire manifest
and every staged image before device access. All current ROM digests
must match the previous or desired image before the first write.

The worker processes higher addresses first and skips unchanged ranges.
It never fills gaps between ranges. Durable files named
`UUID.range-INDEX-STATE` record started, verified or unchanged. A started
range without verification has unknown status. Preserve these records,
the request and the board pending marker on interruption. Reconcile
each range independently before a newly approved attempt. Never infer
successful boot from ROM checksums or re-submit an interrupted upload.

For a successful physical multi-range task, `ranges` is the ordered list
of progress events. Each event contains the zero-based manifest `index`,
its exact `address` and `state`. In descending index order, each range
must have either one `unchanged` event or `started` then `verified`.
`programmed` must agree with the presence of at least one verified write.
The CLI validates this sequence before accepting a live or archived
result and preserves it in the client receipt. When supplying a journal
directory to `job --archive`, include each corresponding progress file.
Missing, contradictory or mismatched evidence prevents reconciliation.
A standalone result file only supports checking the embedded sequence.

For a private journal with a pending multi-range ESP request, the CLI
returns an error and leaves the receipt unchanged. If the marker matches
the bound request and progress is a valid prefix, the JSON error includes
`task_id`, `observed_ranges` and `replay: false`. An empty prefix proves
nothing about the device. Even a complete prefix cannot resolve a pending
board. Preserve the journal for independent reconciliation. A missing
or contradictory record must never trigger automatic resubmission.

### Wire format

Require managed_r2, managed_esp or managed_c6 in features, the same capability on the
serial endpoint, a published program_grant and matching rewrite policy.
Send op upgrade, version 2, purpose equal to that capability, task_id
equal to the grant, interface, controller, target, files, expected_identity
and expected_instance_id. Send rewrite_matching true only with a separate
matching grant. Validate the upgraded event before sending binary frames.

The big-endian length excludes the length field. The following header is
one kind byte, three zero bytes and a 64-bit ID equal to 1. For kind 7
send the 16-bit file index, 64-bit exact offset and up to 49152 data
bytes. Commit once with an empty kind 8 frame. Kind 9 carries a JSON
response. Acceptance confirms dispatch. Use a new v1 job request pinned
to the original instance to check the outcome. On a restart, reconcile
the private journal offline. Never substitute a new submission for a
lost response. The [fixture protocol](fixture.md) is isolated from these
actions and cannot authorize them.

If acceptance or the final query after commit is uncertain, the package 18
CLI with global `--json` before `flash` emits an error on stderr with
`task_id`, `recover_with` set to `job` and `replay` set to false.
Keep the original endpoint, task ID and receipts directory. Query only.

```sh
labdock --endpoint "$ENDPOINT" --json job "$UUID" --receipts "$RECEIPTS" --wait
```

If device selection or USB binding fails before the hardware operation
starts, the task ends as `failed` with `programmed=false` and no verification.
The host consumes the grant and releases the board only after saving the
failure receipt. Once the operation has started, a lost result or a failed
identity check on exit still requires reconciliation. Never replay the grant.

A new submission for a consumed grant after restart returns
`reconcile_required` before staging. An existing task on the original
instance remains queryable. A physical success receipt records a boolean
`programmed` and `verification` of `rram_readback` for R2 or `rom_md5`
for ESP. The CLI checks those fields and the task fingerprint even
when querying with only the original instance ID. A later
contradictory write status or terminal state is an error. An unresolved
query never authorizes another flash. Use an independently verified
private server journal for offline reconciliation after a restart.

### Verified results after a service restart

When a physical service advertises `job_history`, the same job command
can recover an earlier successful programming result at the original
endpoint. This requires the local physical receipt. The read-only v1
operation sends `task_id`, `fingerprint`, `prior_instance_id` from that
receipt and `expected_instance_id` from the current inventory. The reply
binds the full task to both instances. The CLI retains the original
instance on disk. An ordinary `job` still requires the original instance.

The host checks the consumed request, matching terminal record, target
verification, manifest fingerprint and any required range records.
A pending board or incomplete evidence blocks recovery. No command is
resubmitted. Use the private journal to investigate an unresolved result.
A confirmed task describes past programming, never the current image
or application health.

When task summaries are requested, `tasks` belongs to this instance.
The separate `history` is a startup snapshot of up to 20 verified
programming summaries among the latest 64 UUID result files by modification
time. It has no ownership or drain effect. Exact lookups recheck disk
regardless of this display limit.

### Task recovery across clients

The default private directory is labdock/receipts below absolute
XDG_STATE_HOME or HOME/.local/state. Use --receipts to override it.
Keep the same directory for job and offline --archive queries. The CLI
uses receipts.lock to serialize local receipt updates. It
checks the prior receipt before replacing it, including after network
waits. An explicit instance cannot override a present default receipt.

When an upgrade returns an existing task, validate its instance, UUID,
scope, fingerprint, interface, options and files before observing the
state. Send no data frames. Consume a verified full terminal result
without querying again. A pending result may be followed with job.
For --wait, use wait_ms with task_wait and summary_until_terminal with
task_summary. Only uploading and running may be abbreviated. Pin the
fingerprint, persist forward progress and stop requesting summaries on
the first full record. Always require a full terminal record. The CLI
prints the record and exits with code 1 on failed or interrupted. A
physical success also needs the expected verification and write status.

## R2 interactive control

Use a private `r2_session` action for the approved serial identity. The
derived probe advertises `session` and `nrf54l15`. Both clients open
`debug_once` with that action. Each command consumes a fresh server nonce.
Bind the grant, instance, core zero and stop number. The service owns the
board lease until the blocking USB worker exits.

A stopped frame includes R0 through R15 and xPSR in that order. The PC
must match R15. Send one JSON line to the native CLI per frame. Include
the current stop and core. The CLI adds wire identity fields.

The CLI adds `arm_context` to native stopped output, the GDB listener
banner and stopped GDB diagnostics. Its `ipsr` is xPSR bits 8 through
0. Thread mode has kind `thread`. External interrupts have kind `irq`
and a zero-based `irq` number. For example IPSR 46 means IRQ 30.
IPSR 11 gives kind `svc`. This describes the active exception and
is independent of the stop reason. Only a stacked caller, instruction
and reason can identify a particular firmware assertion.
Running replies have no current register snapshot. Ignore absent or
null context. Do not send these diagnostic fields back as commands.

```json
{"op":"batch","core":0,"stop":1,"reads":[{"address":536871168,"length":4}]}
```

Read replies use hexadecimal bytes in address order. A batch accepts
1 to 16 ordered ranges, up to 4096 bytes total. An invalid range rejects
the entire request. `read` takes one address and length. The service
excludes peripheral registers. `breakpoint` takes an even address and an
enabled boolean. The service enumerates the FPB code comparators. An active
or populated bank has zero available slots. By default all memory and register writes are denied.

Use `step` or `continue` at a stop. After a running event, send `poll`,
`interrupt` or `detach`. Each new stop increments the generation.
Detach also works while stopped. The CLI allows ten seconds per decision.
The service expires the wait separately. Client loss requests cleanup.
Check the application separately even after a confirmed running exit.
A reset requires a separate `r2_reset` grant and `--once reset`. It uses
SYSRESETREQ and requires fresh reset status. Never replay an uncertain
operation. Check the original journal first.

A service can instead authorize `r2_session_reset`. It advertises
`session_reset`. The client must also select `--reset-on-detach`.
Explicit detach requests one guarded software reset after debug cleanup.
Loss of a command, timeout or native EOF skips reset. A detach reply
must report both system_reset and reset_seen for this policy.

### Held entry and client loss

Only the operator can enable held entry. Set `from_halt` to true in
the session grant and add `--from-halt` on the client. The worker
requires the expected halted state and debug mask. An ordinary entry
requires a running core. A hold policy also verifies the halt in an
independent SWD connection after DP power release.

| Entry | Explicit detach | Grant action | Extra grant fields | Client flags | Wire action |
| --- | --- | --- | --- | --- | --- |
| Running | Resume | r2_session | None | None | session |
| Running | Hold | r2_session | hold_on_detach | --hold-on-detach | session_hold |
| Running | Reset | r2_session_reset | None | --reset-on-detach | session_reset |
| Halted | Resume | r2_session | from_halt | --from-halt | held_resume |
| Halted | Hold | r2_session | from_halt, hold_on_detach | --from-halt --hold-on-detach | held_hold |
| Halted | Reset | r2_session_reset | from_halt | --from-halt --reset-on-detach | held_reset |

Set each listed field to boolean true. On loss the worker removes its
own breakpoints and checks the actual state. A stopped core stays halted.
A running core continues. Check the journal and application before a
new grant. An unresolved marker blocks further access. Never clear it
just to reconnect. A running core can be stuck in a firmware exception.

For example, issue a private file with the following shape after the
[hardware checks](../../CONTRIBUTING.md#hardware-tests). Replace each placeholder.
Use a private directory owned by the service account, mode 0700, and a
regular grant file, mode 0600. Keep the same durable state directory
across service restarts and grant replacements.

```json
{
  "SERIAL_ID": {
    "grant": "FRESH_UUID",
    "serial_sha256": "LOCAL_DISCOVERY_DIGEST",
    "action": {"type": "r2_session", "hold_on_detach": true}
  }
}
```

For a programming grant also provide `--staging-dir "$SCRATCH"`. Use
two existing private directories with separate lifetimes. Neither can
contain the other. The physical upload quota defaults to 128 MiB and
`--staging-mib` accepts 1 through 256. The headless router configuration
limits scratch reservations to 16 MiB and supplies no programming grants.

Add `--grants "$STATE/grants.json"` to the restricted physical
serve command. Use the
published probe ID for debug. Choose one of the following clients per grant.
The second prints a loopback port for a single GDB client. Prepare the GDB
command first to stay inside the decision timeout.

```sh
labdock --endpoint "$ENDPOINT" debug "$PROBE" --target nrf54l15 --grant "$UUID" --hold-on-detach
labdock --endpoint "$ENDPOINT" bridge debug "$PROBE" --target nrf54l15 --grant "$UUID" --hold-on-detach
```

### Read-only GDB monitor commands

With an interactive R2, C3 or C6 session halted, the bridge accepts
four exact lowercase commands. It decodes the RSP qRcmd payload locally.
No query consumes a hardware nonce or resumes execution.

| Command | Answer |
| --- | --- |
| `monitor help` | Supported names |
| `monitor status` | Halted PC from the validated register snapshot |
| `monitor show target` | The grant-bound target name |
| `monitor show cores` | The selected core in this session |

The PC reflects the current stop. It cannot establish application
liveness after detach. Use normal GDB continue, interrupt and step
controls for execution. Chained commands, monitor reset, monitor writes,
host access and other monitor commands return E01. Restricted diagnostic
sessions retain their previous command set.

### Managing hardware breakpoints

R2 sessions and C3/C6 riscv_debug sessions report breakpoint_capacity
and breakpoints in native state frames. Capacity is the number of usable
hardware slots. The list contains the requested instruction addresses.
Use the reported count for this attach. Never assume the same number
on another target. On R2 the GDB banner includes capacity. On C3 and
C6 the bridge sends a capacity notice to stderr after remote attach.
The CLI reserves the local socket first. Wait for the JSON banner with
stop 1 before connecting. The CPU is already halted at this point.
Start the GDB client promptly. The interactive bridge watches for
remote loss while waiting up to 115 seconds for the first command.

Set distinct addresses with several breakpoint commands at the same
stop. Repeating an enabled address costs no additional slot. Disable
one address to reuse its slot. When full, R2 returns data false, RISC-V
returns rejected and GDB receives E01. Existing entries stay in place.
Do not patch flash or rotate breakpoints in the background.

Use `info breakpoints` in GDB. Keep a free slot for a temporary return
breakpoint when using `next`, `nexti` or `finish`. Disable a less relevant
breakpoint by its GDB number if needed. GDB may defer insertion until
continue and remove traps on each stop. A logical GDB list alone does
not establish which instructions the MCU can catch simultaneously.

### R2 register and RAM edits

An optional edits object on r2_session or r2_session_reset grants writes.
Set only the fields needed for this window. The following action permits
R0 through R12. SP, LR, PC and xPSR remain protected.

```json
{"type":"r2_session","edits":{"registers":true}}
```

To grant RAM edits, set edits.write to an object with address and
length. Both must be multiples of four, the length must be positive
and the entire range must fit in [0x20000060, 0x20040000). Choose an
application-owned scratch area verified against the deployed ELF.
Exclude the first 96 SRAM bytes from reads, snapshots, breakpoints and
writes because they belong to KMU. The R2 fields psp_s and psplim_s
report the secure process stack pointer and hardware limit. Do not
infer a scratch area from the stack pointer alone or reuse a previous
address across firmware changes.

Inspect the edits field on the published probe. While stopped, use
`{"op":"register","core":0,"stop":1,"index":3,"value":71}` only after
saving the original register. The write operation takes address and
bytes (1 through 128 octets per decision). GDB P, M and X follow the
same policy. The service reads back the affected words, preserves
neighbors on partial stores and refreshes the register snapshot after
a register write. Successful edits retain the current stop and count
toward data.writes in the terminal record. Restore values explicitly
before continuing. Edits survive detach. An incomplete command can
leave changed state. Preserve the journal and inspect before recovery.

With a matching service the native client reports op, elapsed_us and
driver_us. GDB prints timings on bridge stderr. The stopped reason can
refer to the earlier stop. Group replies by operation. A continue or
poll can include a 100 ms server wait for a stop. A waiting_for_reply
notice means the request is outstanding. Keep the original decision
and exit deadlines. Never replay an uncertain edit or instruction.

### Snapshot and framed reads

Use positive, strictly increasing request numbers for these two operations.
The following sequence assumes a stopped core at generation 1. Only use
addresses approved for the installed firmware.

```jsonl
{"op":"step_snapshot","request":1,"core":0,"stop":1,"registers":[15,13],"reads":[{"address":536871168,"length":16}]}
{"op":"ram","request":2,"core":0,"stop":2,"address":536871168,"length":16}
{"op":"detach","core":0,"stop":2}
```

A snapshot performs one step and returns a new stop, the full register
set and ordered subsets in data. Select unique registers 0 through 16.
Use up to 16 RAM ranges totalling at most 4096 bytes. A failed read after
a step does not authorize another step.

A ram request keeps the same stop. The package 18 pair accepts any byte
address and 1 through 65536 bytes wholly inside 0x20000060 through
0x2003ffff. It trims the first and last internal SWD lines before hashing
and sending. Older peers require 16-byte alignment of both fields.
Each ram_data event carries a Base64 chunk of at most 4096 bytes and a
byte offset. The CLI verifies instance, grant, core, stop, request,
offsets, lengths and the final SHA-256 before emitting any bytes. Keep
output private. SDK symbols must correspond to the deployed image.

## Physical firmware inputs

Use the serial ID for programming. A single grant covers exactly one
canonical byte range. The image and flash commands share the parser.
Use at most 16 inputs. An ordinary multi-file submission must be
contiguous and non-overlapping. Components are sorted by physical
address and sent as a single BIN file. A grant binds its address,
size and lowercase SHA-256. Record a trusted recovery image and check
the board identity and current application separately before starting.

### R2

Use BIN with an explicit load address or an addressed Intel HEX or
32-bit little-endian ARM ELF. ELF uses file-backed PT_LOAD bytes.
An unsigned development ELF without the complete MCUboot container
does not constitute a signed application. For MCUboot, use the primary
slot at 0x20000 only, up to 0xd0000 bytes. Final alignment uses FF
through the next 16-byte boundary. The original bootloader, secondary
slot, filesystems and configuration remain outside that range.

```sh
labdock image --target nrf54l15 --public-key-der-hex "$PUBLIC_DER_HEX" app.signed.bin@0x20000
labdock --endpoint "$ENDPOINT" debug "$PROBE" --target nrf54l15 --once digest
labdock --endpoint "$ENDPOINT" flash "$SERIAL_ID" --target nrf54l15 --grant "$UUID" \
  --image app.signed.bin@0x20000 --receipts "$RECEIPTS" --wait
```

The digest and flash commands require separate grants. For the first,
set type to r2_digest and size to the canonical image size. The worker
returns SHA-256 for exactly that prefix without halting the core. Check
the returned extent and expected application. For the second, set type
to r2_program and supply address, size, sha256, previous_sha256 and, for
a signed image, public_key_der_hex. Supply the trusted public key in
hex-encoded SubjectPublicKeyInfo DER. Never send a private key. The
offline image command verifies the signature only when given the key.

The service checks the payload digest and the signature with Ed25519
or P-256 before hardware reservation. It compares the installed TLV
type and key hash before enabling writes. Hash-only replacements require
a hash-only installation. Do not infer board trust from a parser pass.
The service first compares the MCUboot application while the core runs.
An exact match with stable controller and target state returns
`programmed: false` without halting the core. If the bytes differ, the
service halts the core and checks the installed image and preimage
digest before enabling writes. Only changed RRAM lines are written.
A changed application requires
complete readback before one SYSRESETREQ. Uncertain application writes
leave the target halted for recovery. The separate 16-byte padding
experiment at 0xec000 is restricted to an extent outside the installed
MCUboot payload and TLVs. It does not qualify a whole application.

#### Standalone images on disposable nRF54L15 boards

Replacing the bootloader destroys the existing boot path. Use this
only with explicit operator approval, a trusted board-specific image
linked at zero and a separate recovery method. This mode does not
authenticate MCUboot signatures or provision UICR. The service refuses
configured UICR.BOOTCONF and cannot perform a factory erase.

Set `standalone: true` on the separate `r2_digest` grant. Verify that
the returned address is zero and the size covers the complete padded
image. Bind that digest as `previous_sha256` on `r2_program` with
`replace_bootloader: true`, address zero, size and the new SHA-256.
Omit the public key. Both flags default to false. The image must be
256–65536 bytes after 16-byte alignment, with an aligned initial stack
in RAM and a Thumb reset vector inside the image. Verify the booted
application separately after readback and reset.

### C6

Starting with package 18, the ESP32-C3, C6 and S3 image and flash commands
accept Intel HEX (.hex or .ihex) with absolute flash offsets, plus
BIN@ADDRESS. Use physical flash offsets within the first 4 MiB.
Do not use the virtual addresses from a linked ESP application ELF.
An image at zero still needs the correct chip, a valid boot header and
checksum. Supply the exact trusted sector BIN for partial HEX overlays.
No holes are implicitly filled. The same canonical BIN grant covers
equivalent inputs.

```sh
labdock image --target esp32c6 --preserve-from old.bin@0x10000 patch.hex
labdock --endpoint "$ENDPOINT" --json flash "$SERIAL_ID" --target esp32c6 --grant "$UUID" \
  --preserve-from old.bin@0x10000 --image patch.hex --receipts "$RECEIPTS" --wait
```

Use c6_program with address, size, sha256 and previous_md5. Use whole
4096-byte sectors inside the 4 MiB profile. The previous MD5 is the
ROM checksum for that exact span. The grant and upload use SHA-256.
An image starting at zero must pass C6 boot image checks. The old
c6_program35_sectors grant remains specific to the pinned test image.
Only that grant can authorize rewrite_matching. For a new USB enumeration
see [first ROM entry](#first-rom-entry-on-c3-c6-and-s3) before issuing a grant.

```sh
labdock image --target esp32c6 --preserve-from old.bin@0x10000 part.bin@0x10040
labdock --endpoint "$ENDPOINT" flash "$SERIAL_ID" --target esp32c6 --grant "$UUID" \
  --preserve-from old.bin@0x10000 --image part.bin@0x10040 --receipts "$RECEIPTS" --wait
```

For a partial-sector update, supply the trusted, complete old sectors
with preserve-from. The file must cover precisely the affected sectors.
Overlaps and wholly untouched sectors are rejected. The client combines
the bytes locally and includes previous_md5 in the request and task
fingerprint. It must match the grant. The service checks the device
before changing flash and checks the resulting ROM digest. Repeat
--image for each input. No device dump or implicit fill is performed.

An already matching image can complete without programming. Successful
readback does not establish boot, application function or low-power exit.
Reconcile a missing response with job and the saved receipt. Do not
resend flash, change the task ID to retry or delete an unresolved journal.

## Read-only monitor handoff

Use this only with a published programming grant and the monitor_handoff
feature. Choose a controller name for both commands. The controller
coordinates ownership. Authorization still depends on the private grant,
device identity, transport and instance checks. Start the first command
in a separate terminal and wait for connected.

```sh
labdock --endpoint "$ENDPOINT" --controller "$OWNER" --json serial "$SERIAL_ID" \
  --follow --handoff-grant "$UUID"
labdock --endpoint "$ENDPOINT" --controller "$OWNER" --json flash "$SERIAL_ID" \
  --target "$TARGET" --grant "$UUID" --image "$SPEC" --receipts "$RECEIPTS" --wait
```

The serial request must contain handoff_grant, close_on_gap true,
expected_identity and expected_instance_id. The service accepts only
ping and close on this monitor. Ordinary serial sessions and binary
bridges retain their exclusive lease. No automatic yielding applies to
them. The same controller can reserve one matching task while the
monitor keeps receiving. A rejected or incomplete upload releases that
reservation without requesting a pause.

After validated commit the service verifies the published identity
and requests a pause. The monitor receives a paused state with
reception_gap true. The service must restore and close its terminal,
verify the binding and signal release before hardware dispatch. The
reservation prevents another open between release and dispatch.
The worker rechecks the board at open. Missing release confirmation
cancels dispatch. If the client loses a response, query the task and
the saved receipt. Never retry the upload automatically.

The CLI reports a gap and waits up to 330 seconds with this option.
It rechecks the same instance and strong identity, then opens a new
read-only client session when free. Once the grant is no longer
advertised it drops that grant from future requests. Reconnection
does not imply programming success. Check the task independently.

### ESP ROM data transfer

The host receives the original image bytes. For a changed, sector-aligned
ESP range it uses zlib with the ROM compressed write commands when that
saves at least one 1024-byte block. The last compressed packet carries
its exact length. The host selects the encoding before the first erase
command for that range. A failed command never triggers a second write
with another encoding. The grant, old-content check and final ROM MD5
all refer to the uncompressed bytes.

### ESP32-C3 and ESP32-S3

Select the strong serial ID from local discovery. The native USB VID and
PID are identical across models. A one-use action
`{"type":"esp_rom_reset","size":262144}` explicitly permits a reset into
ROM, identification, digest of the sector-aligned prefix and reboot.
For any of C3, C6 and S3, add an optional address in bytes to select a
different range. For example, `{"type":"esp_rom_reset","address":65536,"size":4096}`
reads the digest of sector 16. Both values must be multiples of 4096.
The nonempty range must fit inside the first 4 MiB. Use matching peers.
The CLI compares the returned address and size with the advertised range.
Run `labdock --endpoint "$ENDPOINT" debug "$JTAG_ID" --target esp --once rom-reset`.
The result gives the actual chip and previous MD5. It does not verify
the application after reboot. Independently confirm its state.

For a separate programming window use `esp_program` with target
`esp32c3` or `esp32s3`, address, size, sha256 and previous_md5.
The feature name is `managed_esp`. Use the same image and flash syntax
as C6 with the corresponding target. The service checks the ROM chip
before SPI access. Both client and service validate the zero-offset
boot chip, checksum, optional digest and 4 MiB header. The range must
cover whole sectors in the first 4 MiB. Keep the old C6 grant separate.
All ESP models deliberately share the legacy c6 pending-file namespace
to prevent a target change from bypassing a reservation.

### First ROM entry on C3, C6 and S3

An extra reset requires explicit authorization in the private grant.
Choose one of the following before starting the service.

| Action | Optional field |
| --- | --- |
| esp_rom_reset | Set `wake_target` to `esp32c3`, `esp32c6` or `esp32s3` |
| c6_program | `"c6_wake":true` |
| esp_program or esp_ranges | `"wake":true` uses the grant target. The older `c3_wake` field is C3-only |

Omitting the field keeps one loader entry. A wake grant adds a line-only
DTR and RTS cycle before the loader opens. The service holds the board
lease and USB claim, restores and closes CDC, validates the same binding,
then opens a fresh handle. A failure at any point stops the operation.
Select by verified serial identity. The wake target is checked against
the actual chip **after reset** and before SPI access. No JTAG probe
or automatic target selection is involved.

Target-bound ESP programming and digest checks release RTS first,
discard stale input during reset and check the boot banner after release.
An observed flash boot stops entry. An unknown banner gets one more
sample after 500 ms. A silent port can proceed to one SYNC. Require all
eight replies, chip and security checks, then the requested range checks.
On timeout the server reports the reply index, skipped byte count and
decoded frame length. `frame=none` means no SLIP delimiter arrived.
Keep interrupted reservations and reconcile independently. Never repeat
SYNC or a write on an uncertain outcome.

```sh
labdock --endpoint "$ENDPOINT" --json flash "$SERIAL_ID" --grant "$GRANT" \
  --target esp32c3 --image "$BIN@0" --receipts "$RECEIPTS" --wait
```

Check the terminal task and service journal. A succeeded task with
`programmed:true` and `verification:rom_md5` confirms the write and ROM
comparison. Verify boot separately. Use the command for the known application.
The current C3 fixture
uses V and two 16-byte replies. Q applies only to the earlier fixture.

The separate `esp_jtag_inspect` action requires target and exposes
`--once inspect` with that target. It selects individual TAPs with the
other core in BYPASS. A TAP ID alone does not prove CPU execution.

### Interactive RISC-V debug

Use a running ESP32-C3 or C6 with inactive watchdogs, a free execution
trigger and a matching application ELF. Follow the private file and
fresh UUID rules in [held entry and client loss](#held-entry-and-client-loss).
Bind the serial ID and digest. Select one of these action objects.

```json
{"type":"riscv_debug","access":{"target":"esp32c3"}}
```

The above permits execution control, register inspection and data RAM
reads. To enable editing, opt into register writes and/or a word-aligned
RAM interval. This example applies only to the C6 array.
Use an application-owned scratch range. A halted CPU cannot prevent DMA.

```json
{"type":"riscv_debug","access":{"target":"esp32c6","registers":true,"write":{"address":1082183296,"length":4}}}
```

Select the derived JTAG interface with capability interactive and verify
the access object in the inventory. Choose one client per grant.

```sh
labdock --endpoint "$ENDPOINT" --json debug "$JTAG_ID" --target "$TARGET" --grant "$GRANT"
labdock --endpoint "$ENDPOINT" --json bridge debug "$JTAG_ID" --target "$TARGET" --grant "$GRANT"
```

The bridge prints a loopback port. On a trusted client, connect once.

```sh
riscv64-zephyr-elf-gdb -nx -ex 'set architecture riscv:rv32' \
  -ex 'set trust-readonly-sections on' -ex "file $ELF" \
  -ex "target remote 127.0.0.1:$PORT"
```

Inspect with `info registers`, `bt` and `x/8wx $sp`. Try `hbreak transform`
on the C3 V application, `continue`, `delete breakpoints`, `si` and
`continue`. Interrupt with Ctrl-C and finish with `detach`. Both break
and hbreak share [the hardware slots](#managing-hardware-breakpoints). Code bytes come from the local ELF.
For a permitted edit save the value first, for example `set $saved=$t3`,
`set $t3=0x1234abcd`, `p/x $t3`, `set $t3=$saved`, `p/x $t3`. Verify memory
edits the same way before resuming. Changes persist across detach.

Native attach halts immediately at stop 1. Send one JSON line per decision.
Wait for each reply. This C3 example assumes a breakpoint hit at stop 2.
After the second continue wait for running before requesting interrupt.

```jsonl
{"op":"breakpoint","address":1107296256,"enabled":true,"core":0,"stop":1}
{"op":"continue","core":0,"stop":1}
{"op":"breakpoint","address":1107296256,"enabled":false,"core":0,"stop":2}
{"op":"read","address":1070118912,"length":16,"core":0,"stop":2}
{"op":"step","core":0,"stop":2}
{"op":"continue","core":0,"stop":3}
{"op":"interrupt","core":0,"stop":3}
{"op":"detach","core":0,"stop":4}
```

- Each stop includes x0 through x31 and PC at index 32. Step, breakpoint
  hit and interrupt advance stop. There is no step count budget. The
  register command takes index and value, writes x1 through x31 or PC,
  and returns a fresh snapshot at the same stop. PC and breakpoint
  addresses must be halfword aligned in 0x42000000, 0x42400000).
- Read any nonempty subrange of [0x3fc80000, 0x3fce0000) on C3 or
  [0x40800000, 0x40880000) on C6. Native reads join 4096-byte chunks.
  GDB m accepts up to 8192 bytes per packet. A write takes address and
  bytes (an array of 1 to 4096 octets). Each affected word is merged
  and read back. A failed write may have partially applied. No MMIO
  or flash edits. GDB P, M and X use the same permissions.
- The CLI binds each wire command to v, instance_id, grant, nonce,
  seq, core and stop. Each nonterminal exchange consumes a sequence.
  Continue from the same trigger steps over it before rearming. The
  client polls during free execution. While stopped the client allows
  115 seconds for a decision and the server allows 120 seconds. Native
  EOF requests detach. On loss the worker attempts trigger restoration
  and running exit. Require a released receipt and check application
  health independently. Preserve pending state after any uncertainty.

#### Interpreting debug progress

Drain stdout and stderr concurrently. Protect traces as private target
data. Native replies include operation timing on stdout. GDB operation
summaries go to bridge stderr. Use `python tools/lab/debug_response.py "$TRACE"`
on either JSONL stream. Each slowest entry pairs the command sequence and
elapsed time with the same reply's driver time. The residual includes
transport and client processing. Keep the terminal receipt separately.

| Field or event | Agent action |
| --- | --- |
| elapsed_us and driver_us | Client command duration includes transmission, service work and decoding. Driver time covers the service handler. The difference includes transport and scheduling. Neither measures pure MCU execution |
| running_ms | The last poll confirmed running. Expect a heartbeat about once a second. Wait for a stop or explicitly interrupt |
| wait_ms | Time from continue acknowledgement to observing a stop, including execution, polling and the final exchange. Do not add elapsed_us again |
| waiting_for_reply | An exchange is outstanding. Wait for its result within the 30-second reply deadline. Never resend a step, continue or write |
| reading_memory | Completed and total byte counts across multiple replies. Wait for the assembled result |
| Timeout, transport loss or missing receipt | Outcome uncertain. Inspect the private journal and target state before authorizing new work |

### RISC-V application control

This section describes the older restricted riscv_session action.

Use a running C3 or C6 with a known application, inactive watchdogs and
a free hardware trigger. This action does not use UART or fixed marker
values. Confirm firmware identity and the expected exit state separately.
A TAP match identifies the chip family, not the installed application.

The operator sets the action in the private grant. The following JSON
matches the [package 12 C3 application.
Resolve the breakpoint and RAM symbols from the actual ELF for each build.

```json
{"type":"riscv_session","policy":{"target":"esp32c3","breakpoint":1107296256,"address":1070118912,"words":4,"steps":3}}
```

Use esp32c3 or esp32c6. The halfword-aligned execution address must be
in 0x42000000, 0x42400000). Choose a frequently executed instruction.
The initial trigger wait has a 200 ms guard. The word-aligned RAM snapshot
covers 1 through 64 words within [0x3fc80000, 0x3fce0000) on C3 or
[0x40800000, 0x40880000) on C6. Limit single steps to 1 through 16.
For backtraces, grant a stack interval covering the required saved registers.
Keep stack contents private.

Use a fresh UUID for each session. Choose one client and omit --core.

```sh
labdock --endpoint "$ENDPOINT" --json debug "$JTAG_ID" --target "$TARGET" --grant "$GRANT"
labdock --endpoint "$ENDPOINT" --json bridge debug "$JTAG_ID" --target "$TARGET" --grant "$GRANT"
```

The inventory and stop events carry the policy under riscv. The initial
stop has cause 2. Each following stop must have cause 4. The CLI checks
the policy, identity, stop index, PC, 33 registers and RAM extent before
accepting a decision. Send one line per stop within 10 seconds, for example
`{"op":"step","core":0,"stop":1}` then
`{"op":"detach","core":0,"stop":2}`. Native EOF requests detach.
The GDB adapter serves g, p and m from the current snapshot. Use
`set architecture riscv:rv32`, a matching local ELF, `set trust-readonly-sections on`,
the announced loopback port, si, bt and detach. GDB cannot change the
trigger, write registers or memory, or continue freely.

The worker restores the trigger before presenting the initial stop.
It checks the saved step configuration, running state, sampled watchdogs
and debug module release on exit. A missing client decision triggers a
running-exit attempt and an abandoned result on successful cleanup.
Confirm application liveness independently. Preserve any pending
reservation after uncertain control. Never replay an instruction.

### ESP bench core control

Only issue these qualification grants on the [exact disposable bench
images. The program counter,
stack and RAM checks depend on those builds. A grant authorizes a temporary
halt on a running target and a running exit. There is no held entry.
Uncertain control can leave a core halted. Retain the pending reservation
and reconcile physically. Never reissue a step after a lost response.

| Private grant action | CLI arguments after the probe ID |
| --- | --- |
| `{"type":"s3_snapshot","core":0}` | `--target esp32s3 --once snapshot --core 0` |
| `{"type":"s3_step","core":1}` | `--target esp32s3 --once step --core 1` |
| `{"type":"c3_step"}` | `--target esp32c3 --once step` |

Use a new UUID for each case. On S3 choose 0 or 1 in both grant and
request. The CLI checks the inventory core before submission. The service
checks it again before acquiring the board. Both cores must advance
over CDC before a halt and after release. S3 reads the current sixteen
address registers, WINDOWBASE, EPC6, EPS6, DEBUGCAUSE, PRID and four
watchdog registers. The single step uses ICOUNT and restores it after
the stop. C3 uses a free hardware trigger and validates the heartbeat,
stack, link register and the ADDI result. The service does not disable
watchdogs. Complete physical qualification and fault testing before
enabling these grants for routine use.

### Interactive C3 control

Use the exact C3 bench application and a new private
`{"type":"c3_session"}` grant for each session. Choose one client.
The only hart is core 0. Omit --core on the CLI.

```sh
labdock --endpoint "$ENDPOINT" --json debug "$JTAG_ID" --target esp32c3 --grant "$GRANT"
labdock --endpoint "$ENDPOINT" --json bridge debug "$JTAG_ID" --target esp32c3 --grant "$GRANT"
```

The service checks two CDC replies and a running hart before entering
the marker. The native CLI prints a stopped event at 0x420031dc. Within
10 seconds respond on stdin with one JSON line. Send
`{"core":0,"stop":1,"op":"detach"}` to finish immediately or
`{"core":0,"stop":1,"op":"step"}` to execute ADDI. At stop 2 send
`{"core":0,"stop":2,"op":"detach"}`. Native EOF requests detach.
The CLI binds each decision to the grant and the current stop nonce.

For GDB, use the loopback port from the bridge banner and the matching
ELF. The same 10-second limit per stop includes the initial connection.

```sh
riscv64-zephyr-elf-gdb -nx -batch -ex 'set architecture riscv:rv32' \
  -ex 'set trust-readonly-sections on' -ex "file $ELF" \
  -ex "target remote 127.0.0.1:$PORT" -ex 'p/x $pc' -ex 'p/x $ra' \
  -ex 'p/x $sp' -ex 'p/x $a0' -ex si -ex 'p/x $pc' -ex 'p/x $a0' \
  -ex 'x/wx 0x3fc8b798' -ex 'info threads' -ex 'bt 2' -ex detach
```

GDB reads the stopped registers and, after the step, one cached word
at 0x3fc8b798. Continue, extra steps, arbitrary memory and writes are
unavailable. If the client disappears at a stop, the service attempts
running exit and records abandonment on confirmed release. Check the
journal, lease and application heartbeat before further work. An
unknown result never authorizes replay.

### Interactive S3 control

This running-entry qualification mode uses the same two-core image and
the same exclusive board lease. Use a fresh private action such as
`{"type":"s3_session","core":0,"steps":3}`. Select one core (0 or 1)
and a maximum of 1 to 16 individual instructions. Use the published JTAG
identity and one-use UUID. Choose one client per grant.

```sh
labdock --endpoint "$ENDPOINT" --json debug "$JTAG_ID" --target esp32s3 --core 0 --grant "$GRANT"
labdock --endpoint "$ENDPOINT" --json bridge debug "$JTAG_ID" --target esp32s3 --core 0 --grant "$GRANT"
```

Native control prints a stopped event. Respond to that stop with one
JSON line such as `{"op":"step","core":0,"stop":1}`. End explicitly
with `{"op":"detach","core":0,"stop":2}` using the actual generation.
The wire command adds v1, grant and the fresh nonce from the stop.
The service rejects an incorrect nonce, grant, core, stop or step budget.

For the bridge, connect Zephyr SDK 1.0.1 Xtensa GDB to the printed
loopback port. Load the matching ELF locally for symbols. In GDB use
`set trust-readonly-sections on`, `target remote 127.0.0.1:PORT`,
`p/x $prid`, `p/x $a1`, `si`, `bt` and `detach`. Automate the commands
to respect the 10-second client decision deadline per stop, including
initial GDB connection. Only detach confirms the requested running exit.
Verify the final service result and independently check both counters.

The session exposes one thread for the chosen core, a current register
window, selected special registers and a read-only stack snapshot from
SP minus 16 up to the stack end, capped at 256 bytes. Missing registers
are unavailable. Code from the ELF is local. No arbitrary remote memory,
writes, breakpoints, continue, simultaneous cross-core control or general
unwinding is supported. Interactive EOF, timeout or an invalid command
while halted can leave the CPU stopped and the reservation pending.
Reconcile physically before issuing another grant. Do not replay.

### Coordinated S3 control

All three hosts implement the same S3 actions. Use an exact published
board ID, serial digest and new one-use grant. The JTAG selector is the
probe in that board group. Verify the firmware before requesting a
fixture session. The same USB VID and PID can describe other ESP chips.

**Immediate snapshot.** A grant with
`{"type":"s3_dual_snapshot"}` permits one bounded running-entry capture.

```sh
labdock --endpoint "$ENDPOINT" --json debug "$JTAG_ID" --target esp32s3 --once dual-snapshot
```

The host checks two TAPs, active debug power, running entry and debug
ownership before requesting the two stops. Both must report stopped.
The host reads PC, PS, SP, debug cause, PRID and window state for both,
restores scratch registers, resumes the cores and verifies their DCRs.
The result contains both ID codes and zero steps. The host does not wait
for a remote decision during the stop. This action uses no CDC data,
stack reads or stepping. It supports serial-first sharing with the
[usual line exclusions](#concurrent-cdc-and-jtag). An active watchdog
can still reset a board. Running debug status alone cannot prove
application health. Never assume the second CPU is active on a
single-core application.

**Interactive fixture session.** Use the known two-counter S3 image and
a grant such as `{"type":"s3_dual","steps":[1,1]}`. Each number is a
separate instruction limit from zero through 16. This operation owns
the whole board because the host checks two CDC heartbeats before debug
and another after release. Use either native input or GDB, omitting
`--core`. The selected-core grant and command above remain separate.

```sh
labdock --endpoint "$ENDPOINT" --json debug "$JTAG_ID" --target esp32s3 --grant "$GRANT"
labdock --endpoint "$ENDPOINT" --json bridge debug "$JTAG_ID" --target esp32s3 --grant "$GRANT"
```

The client requires the advertised `dual` action and `v2_s3_dual` feature.
Use the [v2 debug envelope](#interactive-risc-v-framing) with purpose
`s3_dual`, action `dual` and target `esp32s3`. Each stop has a common
generation, a fresh nonce, both core snapshots in index order, per-core
limits in `steps` and actual counts in `issued`. The following native
sequence uses each core once. Check each response before sending the
next command. A detach ends the entire session.

```jsonl
{"op":"step","core":0,"stop":1}
{"op":"step","core":1,"stop":2}
{"op":"detach","stop":3}
```

The client wraps each command with v1, instance_id, grant and nonce.
The service checks these fields, exact command shape, stop generation
and the selected core's remaining allowance before stepping. Both
snapshots must pass PRID, window, PC, stack, watchdog and stop-cause
checks. The selected PC must change and the sibling snapshot must stay
identical. Both cores are halted together during inspection. The two
halt requests are sequential JTAG operations, without cycle synchronization.

For GDB, use the matching ELF, connect to the printed loopback endpoint,
run `info threads`, `set scheduler-locking step`, `thread 1`, `si`,
`thread 2`, `si` and `detach`. Thread 1 maps to core 0 and thread 2 to
core 1. Read access is limited to the captured register windows and
stack portions. Continue, writes, arbitrary memory and breakpoints
are unsupported. Decide within ten seconds at each stop.

On invalid input, EOF or timeout the host attempts to restore both
known stops. An abandoned session is recorded separately. Never
repeat an uncertain instruction or force a resume when register state
cannot be confirmed. A missing or invalid result requires reconciliation
against the original journal and physical state before any further action.

## Dashboard management

Every non-loopback listener requires pairing and durable private state.
Trusted loopback also requires it with `--require-pairing` or once a
registry exists, even if the last entry has been revoked. The transport
relies on the selected Tailscale node for server identity and encryption.
See the [server](../../src/management.rs) and [client](../../src/management/client.rs).

1. On a fresh v1 connection send `op=pair` with a workstation name and
   32-byte Ed25519 public key array, or `op=auth` with the approved UUID.
   Authentication requires the registered source IP and key.
2. Sign the exact UTF-8 string `labdock/v1/{op}/{addr}/{nonce}` with the
   client key. Use the server socket address with port and the server's
   fresh UUID from `challenge`. Send the signature byte array in a v1
   frame. The server uses strict verification. Private keys stay local.
3. Pairing returns `pairing` with a UUID, code, server_name and 120-second window.
   The server allows eight pending requests, at most three per source
   and 128 approved identities. Approval binds the request ID and displayed
   code to the verified public key. On `paired` the client saves its credential. Rejected,
   disconnected or expired requests cannot authorize a later connection.
4. The `authenticated` reply includes server_name and client_name.
   The client can submit one operation.
   Every paired computer has the same device and dashboard access.
   Device operations still require the applicable grant and lease.
   Revocation closes that identity's tracked connections.
   Existing hardware cleanup and interrupted-job rules still apply.

A dashboard request carries a `body` containing method, input and
instance_id. `clients` lists pending and approved entries. `client`
takes approve, reject or revoke and the target UUID. The rename action
can update only the authenticated client’s own display name and keeps
its ID, key and sessions. Paired computers
cannot revoke their own entry remotely. Local owner controls
remain available for recovery.

For a repeated pair command with the same endpoint and profile, try
`auth` first. Return the existing ID on success. Only an explicit
`unpaired` response starts a new request. Preserve the prior profile on
transport failure, rejected approval or timeout. Check for concurrent
profile changes before atomically replacing the credential.

- `status` returns the operator inventory (including paused groups) and
  revision. Discovery failure still returns the revision and instance ID.
- Each mutation binds `instance_id` and `input.revision` to the displayed
  state. `labels` takes an interface ID, alias and board. `publication` takes
  a group ID as `id` and boolean `enabled`. No grant changes are accepted.
- `restart` requires idle admission and no pending receipts. The owner
  freezes admission, acknowledges, closes clients and re-executes its own
  binary. The PID stays stable. Only a new instance ID confirms recovery.
  The client never automatically resubmits mutations with unknown outcomes.

LuCI and both terminals share revision changes. Local supervisor actions
(start, stop and drain) remain outside this network API.
