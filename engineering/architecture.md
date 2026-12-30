# LabDock architecture

These are design constraints and implementation notes. For the shipping
command set, accepted payloads and limits, see the [user guide](../README.md)
and [physical protocol](protocol/physical.md).
See [bounded operations](protocol/agent-workflows.md) for optional client
results, service capabilities and evidence retention.

## Deployment contract

Ship one `labdock` executable per operating system and architecture. The same
file provides `serve`, interactive tools, automation, and internal workers.
The Linux ARM64 service must operate from a clean directory without a Python
environment, west, a firmware tree, external GDB server, pyOCD, OpenOCD,
esptool, probe-rs CLI, dynamically loaded plugins, or downloaded target packs.
Embed the supported target descriptions and flash algorithms at build time.
Document the provenance and redistribution terms of every embedded artifact.

The primary host is an ARM64 router running OpenWrt. Start with the static [ARM64 musl target](https://doc.rust-lang.org/rustc/platform-support.html).
Run headless under procd with a restricted listener and durable private
state. Package optional LuCI resources separately. Keep the core executable
independent of web components. Use an existing Tailscale installation.

General Linux and macOS are both device hosts and development clients.
Each host must provide interactive TUI and headless operation. Workstations
supply matching ELFs, toolchain GDB and optional IDEs. Start clients on
macOS ARM64 and Linux x86-64 and ARM64. Record host and client capability
independently.
The Rust CLI owns the supported development workflow. No dependency on
the original Python clients, west extension or SDK is required.

## Why execute debug operations on the device host

A single GDB instruction step and register check can require multiple
RSP exchanges. A byte relay keeps these network round trips.
A USB packet tunnel would also put probe timing on the network path.

Keep two interfaces to a single hardware session implementation. Standard GDB
uses the RSP bridge. The native interface places dependent reads next to
the target. No general command interpreter runs on the device host. An IDE using
GDB retains GDB's request pattern. The C6 bridge
serves GDB register and RAM requests from each live stop snapshot on the Mac.
A future Debug Adapter Protocol client
could call the native interface. It is outside the first release.

```text
Development host                              Device host
CLI, UI, automation                           labdock serve
  serial, PTY, local TCP  ── UART stream ──►  UART owner ── tty or USB CDC
  native debug client     ── operations ───►  Debug owner ─┬─ CMSIS-DAP
  GDB on loopback         ── RSP stream ───►  RSP adapter ─┘  or ESP USB JTAG
  artifact and receipt    ── upload, job ──►  Job owner ── verified programmer
                             one Tailscale TCP port
```

## Code boundaries

The Cargo workspace builds one production executable. The same executable
can run a synthetic service with `serve --fixture-only`. External comparison
tools live in `tools/lab/`. The table maps responsibilities to `src/`.

| Owner | Inputs and responsibilities | Outputs and exclusions |
| --- | --- | --- |
| `main.rs`, `dashboard/`, `tui/` | Parse flags, profile precedence, output mode, shutdown signals | Requests and rendered views. No direct USB access |
| `console/`, `bridge/`, `management/` | Serial sessions, local listeners, PTY, pairing and profiles | One explicitly owned session. No automatic replay |
| `network.rs`, `wire.rs` | Tailscale and loopback listeners, outgoing connections, frame limits, codecs and deadlines | Validated requests and events |
| `state.rs` | State directory resolution, lock ownership and atomic private file replacement | Storage primitives shared by the service, clients and installer |
| `registry.rs`, `labels.rs` | Stable serial IDs, publication, aliases and leases | Unambiguous selectors and ownership transitions |
| `service/` | Quotas, discovery notifications, local admin and worker supervision | An owner for every accepted operation. No blocking device I/O on the reactor |
| `hardware/binding.rs`, `hardware/macos.rs`, `hardware/uart/` | USB identity checks, platform handles and serial settings | Verified handles for the requested attachment |
| `hardware/live/` | Discover and open boards, dispatch debug and programming operations | Enforce grants and persist outcomes. Staged lab cases live under `hardware/lab/` |
| `hardware/esp/` | USB CDC and ESP ROM programming | Serial transport, compression and per-segment verification |
| `hardware/probe/` | Indexed probe-rs target data, CMSIS-DAP and ESP USB JTAG | Arm, RISC-V and Xtensa operations on a verified interface, including dual-core S3 and controlled RRAM writes |
| `debug/` | Arm, RISC-V and Xtensa policies, stop validation, native and GDB clients | Shared decision checks independent of USB access |
| `image/`, `jobs/` | Image checks, admission, staging, receipts, history and cleanup | Read-only recovery by task ID. No client-selected executable or server path |
| `install.rs` | Resolve a GitHub release, verify its installer and manage the local Skill | Explicit local commands only. No background updater or remote administration |

Use one small Tokio runtime for sockets, timers and readiness. Start with one
I/O thread on the device host. Measure before increasing it. Each UART has one
nonblocking file owner. A serialized worker owns each active probe session.
Use bounded message queues with cancellation and a dedicated blocking context
for USB calls. Keep discovery separate from the session that holds the probe.

For blocking drivers that cannot be cancelled safely, start the same executable
in a private worker mode. Use inherited pipes and lock descriptors. Launch
workers only for active work. Require parent-death cleanup, a bounded drain
deadline and explicit failure on worker loss. A backend that might still be
writing keeps the device reserved until exit is confirmed. Track each
worker through exit and lock release. Reserve a control slot for interrupts.
A continue request returns control to the worker loop. Poll stop state with
bounded waits so a pending resume cannot starve an interrupt. A hung USB
call leaves the target reserved until the worker exits and the target
state has been reconciled.

### Dependency decisions

[The build script](../build.rs) registers the Espressif plugin on the build
host and embeds the full probe-rs catalog as individually encoded families.
The build verifies exact variant names and unique ESP detection across
all families. A probe operation or B01 decodes one matching family at a time.
The driver borrows its chip description and releases the family before USB transfers.
Only exact targets named by an existing operation are eligible. Serial
discovery and ESP ROM programming use the OS handles directly. The [release process](../packaging/README.md) collects
notices for the actual build graph.

Keep the verified USB interface for the entire operation. A new selector
lookup can match a second physical device. The [two upstream patches](../patches/)
let LabDock supply the already bound transport. `EspUsbJtag` owns the TAP
and chain. `JtagDtm` decodes single and packed replies. `Xdm` issues Nexus
and power operations. The upstream Xtensa encoder supplies the instructions.
Single operations discard failed batches without entering a retry loop.
LabDock owns USB endpoints, capture lengths, packet grouping and timeouts.

The Arm adapter uses upstream `SwdPacket` and `TransferRequest` on the bound
Bulk or HID exchange. It implements probe-rs `DapAccess` and `MemoryInterface`.
Typed DP and AP operations are restricted to the default DP and AP0.
Single words and four-word lines keep increment disabled. Banked reads
restore SELECT on failure. The RRAM path sends four explicit TAR and
DRW pairs in one request.

A default probe-rs 0.32 session can clear external breakpoints, touch
watchdogs or resume a held core on exit. Use explicit stop and release
sequences under the board grant. The RRAM path writes changed lines only,
checks the entire image and resets only after successful verification.
Do not use automatic unlock or whole-chip erase. Review target data,
algorithm provenance and side effects on dependency changes.

### Client interaction

Use `labdock --endpoint HOST:PORT --json list` to inspect capabilities.
The `bridge debug` command exposes a loopback GDB endpoint. The
`labdock --endpoint HOST:PORT --json debug SESSION_INTERFACE --target CHIP`
keeps one interactive process alive. It reads one structured request per
line, replies with the caller's ID and emits separate stop or loss events.
Commands include `halt`, `step`, `registers`, `read_memory`, `breakpoint`,
`continue`, `interrupt` and `detach`. Require an explicit core on multicore
targets when the selection would be ambiguous. EOF ends the session.

Use `labdock --json list` to inspect the selected host and `labdock dashboard
--once` for a terminal snapshot. The [offline measurement script](../tests/interop/measure.py)
exercises local inputs and synthetic serial traffic.

For qualification the same file provides a local `lab` command. It has no
network entry point. A local operator supplies a private case file with
approved identities, operations, limits and output location. A direct
driver run owns the fixture exclusively. A separate loopback run uses the
service as the sole hardware owner. Both use the same adapters, policy and
locks. Production startup never selects lab mode.

## Identity and ownership

| Value | Lifetime and invariant |
| --- | --- |
| `DeviceId` | A verified physical grouping, possibly absent. A path alone cannot establish continuity |
| `InterfaceId` | Stable selector for one published endpoint. Reject ambiguous aliases and stale bindings |
| `Observation` | Backend, identity strength, path, freshness, scan generation and device membership |
| `Lease` | One interface, controller, purpose, generation, lock and optional transfer reservation |
| `SessionId` and `StopId` | One connected operation and one stopped execution generation. Invalidate stale reads |
| `TaskKey` | Service instance UUID and task UUID. The immutable fingerprint distinguishes a replay from a conflict |

### Bind the opened handle

1. Observe devices without opening unrelated endpoints. Check VID,
   serial, interface, topology and probe UID where available. Check
   offline aliases too. Pair FoBE and ESP interfaces only from verified
   composite descriptors or an explicit association. Give ESP debug its
   own interface ID. Never group by VID and PID alone.
2. Resolve one fresh observation. Compare the backend's actual matching
   rules against **all** candidates, including unpublished devices. Treat
   missing or duplicate serials as weak or ambiguous. A first-match API
   cannot establish identity when several devices match.
3. Reserve the affected interfaces atomically. Acquire OS locks in stable
   ID order. Release partial acquisitions on failure. Recheck the generation
   after each asynchronous handoff. Keep device I/O outside the registry
   lock. A stale result cannot release a newer lease.
4. Bind the open to the selected OS device instance and interface. Prefer
   an already verified handle. If the driver enumerates again, require
   proof of continuity through that open. Check the actual handle's OS
   identity, descriptors and interface against the reserved observation
   before attach or I/O. If open itself can toggle lines or halt the target,
   prove the binding and authorize those effects **before open**. Refuse
   the operation if the API cannot do this.
5. A generation change invalidates the attempt. Close the stale handle
   safely and require fresh resolution. After any gap a weak identity
   requires explicit reselection, even on the same path. A strong identity
   still requires the full check. Apply this rule to ROM transitions,
   programming handoffs and monitor recovery.

### Authorize each action

Admit a session only within the operator's local policy for that endpoint.
Check the following conflicts again when an action changes the effect on
the board.

| Currently active | Requested operation | Admission |
| --- | --- | --- |
| UART | Second writer or configuration by another owner | Reject with `busy` |
| [Shared console](protocol/physical.md#shared-serial-console) | Another participant joins | Share live RX. Require a free writer slot or explicit handoff for input. Keep one UART handle |
| UART | Non-resetting debug on another interface of the same board | Allow only when pairing and simultaneous use are qualified |
| Debug | Second debugger, competing flash, or a reset through another endpoint | Reject. Keep native and GDB mutually exclusive |
| UART monitor | Same-controller managed flash on its UART | Reserve during upload. Pause only after validated commit and a fresh identity check |
| Any sibling operation | Board-wide erase, reset, mode switch, or ROM entry | Require an explicitly authorized coordinated handoff or reject |
| Unrelated interfaces | Independent work | Admit within global budgets |

Before dispatch, check the session, lease generation, current identity,
board reservation and allowed effects together. Reserve the conflict set
through completion. Serialize competing changes against that reservation.
Revalidate queued work after a pause or ownership change. Reject a denied
action before issuing any device command. Apply the same checks to v1,
v2, local diagnostics, implicit driver actions and cleanup.

| Action | Additional check |
| --- | --- |
| Attach, detach, watchdog change, breakpoint | Declare all driver side effects and exit policy up front. Allow only qualified hardware breakpoints by default |
| Halt, step, resume, interrupt | Check core scope and affected siblings. A halt can stop firmware UART responses |
| RAM or register read and write | Check direction, stop generation, address range and core. Writes require a separate grant. Reject peripheral access outside the qualified policy |
| Serial configure, open, close or rebind | Check control line transitions, including DTR, RTS and flow control. Reject a reset-capable transition during conflicting debug |
| Reset, ROM entry, erase or program | Reserve the whole board. Check each effect separately at commit and before dispatch. Deny automatic unlock |

If pairing is uncertain, require an explicit association or exclusive bench
access for disruptive operations. A controller string coordinates a handoff.
It cannot grant a permission. Every admitted peer shares the published
policy in v1. Expose only actions safe for all admitted peers. A request
flag or client assertion cannot expand the local policy.

## Transport and trust

Bind one TCP listener on a verified local Tailscale address, default port
48200. Support explicit loopback for development. Reject wildcard and
ordinary LAN binds. Preserve a visible local-only fallback when automatic
address detection fails. Verify that the address belongs to the intended
interface. Restrict access through the existing tailnet policy. The v1 trust
model gives every admitted peer access to published interfaces. Controllers
coordinate leases and grant no identity or privilege. Never change network
policy implicitly. Local GDB and raw UART listeners bind loopback only.

Maintain independent connections for control, each interactive stream and
each upload. Keep interactive connections open with `TCP_NODELAY`. Cap
background transfer queues and pace uploads when interactive delay rises.
Separate connections still share the network path. Preserve application
deadlines under congestion. The service never changes Tailscale routing.
[Direct, peer relay and DERP paths](https://tailscale.com/docs/reference/connection-types)
must be reported separately. Route changes on an intact TCP connection
preserve the same session, deadlines and operation IDs. On EOF or timeout,
fence the stream and reject new actions. A replacement connection never
inherits an interactive lease. Reconcile accepted jobs by instance and UUID.

### Negotiation and binary streams

The current Rust implementation uses a JSON control frame (v1) and
negotiated binary sessions (v2). These version numbers describe the current
[physical](protocol/physical.md) and [fixture](protocol/fixture.md)
protocols. Future changes can revise either format in both Rust peers.

1. A client obtains `list` and checks features on the selected instance.
   Cache capabilities only within that instance. Missing native features
   fail before a lease is taken.
2. A new connection starts with a bounded v1 JSON request. Only when
   advertised, request `upgrade` with version 2, purpose and expected instance.
   The reply accepts the selected features or rejects without side effects.
   Switch framing after the full reply. Never retry an uncertain operation
   with another codec.
3. Proposed v2 frames use a four-byte unsigned big-endian body length,
   one byte each for type and flags, a two-byte reserved zero field and an
   eight-byte big-endian correlation ID, then payload. The length includes
   this 12-byte header. Reject unknown required types, nonzero reserved
   fields, excessive lengths, and invalid state transitions before allocation.
4. Bound the body to 256 KiB and each raw data payload to 48 KiB initially.
   Control payloads use UTF-8 JSON. Data frames carry raw bytes. For uploads
   prefix the chunk with file index and offset, and require contiguous order.
   Define exact widths, error frames, ID scope, close sequence and golden
   vectors before freezing v2. Keep the v1 decoder independent.
5. Preserve v1 stream heartbeat at 10 s, incoming timeout at 45 s, drain
   timeout at 15 s and upload frame deadline at 30 s. Bound concurrent
   waiters and reserve capacity for health and job queries. On pressure,
   stop admitting work before exhausting memory.

Start with two 64 KiB queues per interactive session and a 256 KiB staging
window per upload. Allocate on demand. Enforce an aggregate payload-buffer
budget of 8 MiB on the device host. Account separately for kernel buffers, encoded
frames, target metadata, workers, and log tails. The existing 64 connections,
eight active jobs and 256 retained tasks are upper bounds. Return `busy`
before a lower resource limit is exceeded. Never discard accepted bytes
silently. Flush small control writes promptly. Do not delay interactive
traffic to fill a batch.

## UART

A stream follows `reserved → connected → waiting or paused → connected or
closed`. Initial `ready` only reserves the interface. Accept writes after
`connected`. Stage the settings before open. Verify the effective format
and line transitions on each open, including rebind. Reject a backend that
cannot avoid unauthorized line pulses. Preserve the native console,
data-only PTY and loopback TCP bridge. Drive reads by readiness. Use device
events with bounded rescan as a fallback.
A failed scan marks discovery unknown without closing a working
descriptor. New opens require a fresh unique observation.

Allow several bounded writes in flight. Confirm each write ID after the host
UART accepts all its bytes. An ACK does not prove application processing.
A partial write or lost ACK returns `delivery_unknown`. Never replay it.
On USB loss, fence old writes before publishing the gap. Preserve the lease
for the configured recovery window, initially 15 s, only for a verified
strong identity eligible for recovery. Close weak sessions on any gap.
Network loss ends the interactive lease. With `close_on_gap`, end the old
session permanently at any gap, including programming handoff. Require
fresh identity for the next open.

### Delivery under pressure

Use [serial timing reports](protocol/serial-timing.md) to compare the UART,
network, and local writes for one direct bridge connection.

TCP to UART uses bounded write credit. When the queue fills, stop reading
TCP. For UART to TCP, use negotiated hardware flow control where supported.
Start throttling before the queue fills. Size the remaining headroom from
measured bytes still in flight after the control transition. Count hardware
overruns when observable. Missing counters cannot establish zero loss.

One 64 KiB queue holds `65536 × 10 / baud` seconds of 8N1 payload, about
711 ms at 921600 baud or 328 ms at 2 Mbaud. Kernel and adapter buffers vary.
The 15 s socket drain timeout cannot guarantee this much UART retention.

| Use | Policy when the receiver stalls |
| --- | --- |
| Interactive console | Prioritize fresh input. Report the gap and known loss count or `unknown`. Require explicit acknowledgement before starting a new interval |
| Continuous capture | Permit a larger bounded queue within the shared budget. Optional private disk capture needs operator opt-in, a byte quota and cleanup. Stop with an incomplete result at exhaustion |
| Binary protocol, PTY or raw TCP | Close on any uncertain gap. Report failure on the control channel. Never insert markers into data |
| Qualified RTS/CTS | Pause and resume within verified watermarks. On overrun apply the selected consumer's gap policy |

Default to memory only. Never promise lossless reception during arbitrary
outages from a sender without flow control. A capture file cannot be a
programming input or displace space reserved for a job.

## Debugging

The R2 uses bulk CMSIS-DAP. Require exact probe identity and target.
For `nrf54l` preserve the nRF54L15 part check, locked-target refusal
and no automatic unlock.

The ESP adapters claim the JTAG interface. Exercise the native USB port
on C3 and C6 for RISC-V and S3 for Xtensa. Test [concurrent serial access](https://docs.espressif.com/projects/esp-idf/en/stable/esp32c6/api-guides/usb-serial-jtag-console.html)
and USB disappearance on sleep or reset. A USB-to-UART adapter does not
supply this capability. Other ESP variants require their own board evidence.

### Exit and recovery

Record the entry state of each core, the authorized final state, watchdog
policy, breakpoint ownership and evidence needed to verify cleanup before
admitting attach. If attach changes state before it can be observed, require
an independently known starting state or an explicit policy for unknown entry.
Reject any requested policy the backend cannot enforce.

| Event | Required behavior |
| --- | --- |
| Explicit detach | Apply only the approved per-core hold or resume request. Verify the final state after backend cleanup |
| Client EOF, timeout, link loss, cancellation or service shutdown | Fence queued writes and steps. Preserve stopped cores without implicit resume. Leave running cores running unless a different action was authorized. Use the declared watchdog policy |
| Failure during attach, step or cleanup | Report any unconfirmed transition as unknown. Keep the board unavailable for new work |
| Worker loss or USB removal | Invalidate the session and all stop IDs. Never assume destructors ran. Require fresh identity and explicit reconciliation before reuse |

A normal destructor can itself resume a stopped Xtensa core. Tests must
prove that the selected cleanup path preserves the requested state on
normal return and error unwinding. Do not rely on leaking a session or
killing the worker. If a watchdog change is unavoidable, declare the
specific change before attach. Verify restoration when safe. A residual
change requires prior approval and a visible final report. Never reset
the board just to restore a watchdog.

Keep an unresolved board fenced separately from the expired client
lease. Put a private in-use marker on disk before the first hardware
mutation. Clear it only after confirmed clean exit. On restart, block
mutations on marked boards until the operator reconciles their identity
and state. This marker cannot establish a job result or revive a session.

### Core and memory operations

Use one board owner for both S3 taps. The first qualified dual-core mode
uses all-stop semantics. Map CPU0 and CPU1 to distinct, stable GDB thread
IDs and native core IDs. Halt both for a consistent stop. Step only the
selected core while its sibling remains halted. A partial stop invalidates
the snapshot. A mutation on either core invalidates the shared stop ID.
Report core, stop cause and valid register set for each result.

Provide a bounded bulk read of a verified, side-effect-free RAM span in
P05. Split a 64 KiB operation into ordered data frames with one request ID,
explicit offsets and a final length and digest. Hold the stop generation
through completion. This operation is separate from the 4 KiB snapshot.
Reject wraparound, ambiguous mappings and unsafe ranges before issuing reads.

### GDB compatibility

Reserve the loopback port before hardware attach.
Opening the debug bridge can halt the target. Advertise readiness only after
the backend is usable. Implement a restricted [gdbstub](https://docs.rs/gdbstub/latest/gdbstub/)
adapter over the session owner. The upstream [GDB command](https://github.com/probe-rs/probe-rs/blob/v0.32.0/probe-rs-tools/src/bin/probe-rs/cmd/gdb_server/mod.rs)
is CLI-internal. Validate register layouts, memory maps, breakpoints, stepping,
interrupts, detach, and approved monitor commands against actual toolchain
GDB. Negotiate [no-ack mode](https://sourceware.org/gdb/current/onlinedocs/gdb.html/Packet-Acknowledgment.html)
only when both ends support it. Disallow shell, host files, arbitrary scripts,
unlock, and extra listeners. Decode [RSP operations](https://sourceware.org/gdb/current/onlinedocs/gdb.html/Packets.html)
before authorization. Check `M` and `X` against writable RAM and `P` and
`G` against the register policy. Reject unapproved software breakpoints,
monitor actions, flash aliases and MMIO. Disable `vFlash*` and GDB `load`
until a separately authorized path enforces the same staging, erase and
verification rules as a managed job. Never advertise an unavailable operation.

### Native mode

`labdock debug` owns a persistent interactive or structured
stdin session. One-shot processes cannot inherit a silently held target.
A step request identifies the session, core, prior stop, operation ID,
register selection, and optional RAM ranges. Execute the instruction once,
wait for a stop, collect the requested values locally, then return a stop
ID, reason, PC, registers, range results, and backend duration. Limit the
first snapshot to 4 KiB of explicitly requested RAM. Never speculate on MMIO.
Invalidate the stop on resume, reset, mutation, or disconnect. `continue`
acknowledges admission and emits a later stop event. A priority interrupt
must remain usable while running. On a lost reply report unknown state.
Never repeat a step. Follow the [exit policy](#exit-and-recovery) before
any fresh attachment.

## Managed programming

The client calculates hashes, pins the instance and identity, and atomically
writes a private receipt before submission. Version the canonical task
representation and hash the same normalized options and files on both peers. A duplicate UUID with
identical input returns its record. Different input is a conflict. Serialize
the initial upload reservation before creating staging files. Submission
reserves resources. Only a validated commit admits the programming action.

Apply four independent limits. Test the parser and writer preparation independently.

| Resource | Proposed initial rule on the device host |
| --- | --- |
| Wire input | At most 16 artifacts and 128 MiB total per job |
| Parsing and image construction | At most 16 MiB of live working storage per active parser, including image copies, mapped windows, decompression and sector buffers. Start with one such worker |
| Programmable data | Cap the expanded byte count, segment count and address ranges to the approved target profile. Check erase boundaries and protected areas |
| Disk | Reserve all declared input and scratch space atomically within the configured staging quota (256 MiB maximum). Preserve at least 64 MiB free after reservations, including other approved disk consumers |

Stream to a private directory. Check quotas against actual available space.
Bound parser metadata and checked arithmetic before allocation. Read only
required ELF segments, skip debug data, and validate sparse HEX ranges
without materializing gaps. Reject overlaps and malformed offsets.
Use bounded sector preparation where supported. If the library needs a
whole file or another large copy, account for it before calling it or
reject the image.
Reclaim reservations on failure and reconcile abandoned files on restart
only after checking worker ownership.

Verify sizes, hashes, formats, ranges and resource bounds before pausing a
monitor or touching a target. The service serializes commit with disconnect
and duplicate submissions. Before admission, disconnect cancels staging.
At admission, atomically change the retained task to running and assign
one execution owner before sending acceptance. The service owns that task
even if the reply is lost. After a pause, check identity and policy again.
A failed handoff records failure without starting the writer.

For the MCUboot slot, compare the image while the target runs. An exact
match leaves the application running. A mismatch requires another check
under halt before writing changed RRAM lines and reading back the entire
authorized range. For ESP serial programming, validate explicit BIN address
pairs and verify the result against the requested ranges. Require
separate authority for erase. Preserve image authentication. A target reset
after verified programming and application boot are distinct results.

Use `uploading → running → succeeded, failed or interrupted`. An unknown
outcome is never success. Keep at most 16 KiB of log per job in memory.
Evict completed jobs first and retain them for at most the configured period,
initially seven days. A restart changes the instance and clears live records. Retain private one-use request markers and verified terminal archives for managed hardware jobs.
On uncertainty query the original UUID with its expected instance. Never
automatically resubmit. Add negotiated, task-scoped long polling with a
bounded deadline below the client timeout. Keep polling read-only.
Provide a drain mode that rejects new work, preserves status queries and
waits for accepted jobs. Keep the listener available until authorized
terminal receipts are archived. A forced interruption remains explicit.
Use the [drain procedure](../packaging/openwrt/README.md#upgrade-and-restore)
before service replacement. A persistent host separates the durable
journal from disposable, bounded firmware scratch. Never fall back to a
fresh temporary journal after a mount failure.

## Integration boundary

Use one typed Rust command and client implementation. The CLI exposes
structured results to scripts and CI. A project Skill teaches workflows
and recovery. The CLI is the only client integration. No agent component runs
on the device host. Keep bytes on PTY, TCP or GDB bridges.

The service owns the registry, leases, authorization and journal. A local
operator TUI on Linux or macOS and optional LuCI adapter on OpenWrt use
the same snapshot and restricted management operations. Never let a viewer
claim a device by reading status. Use a private local administrative
boundary distinct from the remote development listener. Keep UI lifecycle
and service ownership explicit.
