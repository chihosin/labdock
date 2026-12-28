# Bounded LabDock operations

The unit of recovery is a run or a program task. A run records one CLI
operation. A program task can outlive both that operation and its host
instance. Preserve both identifiers. Use the [operator Skill](../../.agents/skills/meshbus-labdock/SKILL.md)
for command examples and the [physical protocol](physical.md) for the
underlying lease and device rules.

## Capability checks

Use the approved client and its matching Skill. For an unfamiliar client,
`labdock capabilities` returns a small local JSON description of the
bounded operations. Its scope is the client only. It neither loads a
profile nor checks the host. A missing command or option must stop the
workflow before any write. Never infer support from a version string.
A known single operation can use its own option parsing and live checks
directly. Do not cache host availability or grant state. Existing event
streams and interactive commands keep their own output contracts.
Opt into one result with
`--json --summary` for list, image, bounded serial, flash, job, jobs or
a single native debug action. Treat unsupported combinations as a stop.
Background registration, capture queries and offline run inspection have
separate local results.

1. Resolve a unique interface or capability. With one result, pass its
   run ID as `--selection` on the next command. The client checks the
   endpoint digest, service instance, interface, identity, identity
   strength, group and console session. A preflight selection also
   constrains the operation. Use a fresh selection after replacement.
   For a first bounded exchange on an explicitly approved exact ID,
   `serial ID --strong-id` performs selection within the exchange. It
   requires strong identity, fresh discovery, an idle interface, explicit
   non-pending status and a non-draining host. It cannot accept an alias.
   Pass any prior selection as well. The flag cannot establish that the
   MCU behind an adapter has not been replaced.
2. A version 1 list with `then` set to `serial` may receive an inventory
   with `continue_serial` true. Only then may the client issue one serial
   request on that connection within five seconds. It must contain
   expected identity, instance and close-on-gap. The host rechecks
   paired access and follows ordinary admission. Otherwise the client
   opens a separate connection for the first serial request. It never
   retries an uncertain write on a different connection.
3. `flash --plan` requires the physical inventory feature
   `program_check`. Send the version 2 upgrade metadata with operation
   `program_check` and no payload. The response binds the task and
   instance to an approval boolean. The host checks the existing policy
   and availability without reserving the grant or opening the target.
   Absence of the feature or an unverifiable response prevents submission.
   A ready check cannot reserve a device. The execution path regenerates
   the plan, validates the actual image, then uses the existing upload
   and admission protocol. Do not silently switch to a legacy upload.

## What a result proves

Read the exit status together with version, operation, stage, status,
error, delivery, next and evidence. Only a successful operation exits
zero. A successful check, observation or query proves only that stage.
A normal result contains an opaque run ID. An early argument or
storage error can have no evidence ID.

| Observation | Interpretation |
|---|---|
| not_sent | This invocation has no confirmed send. Check the task ID and receipt before making another decision. |
| unknown | Delivery or outcome cannot be attributed. Stop and inspect the existing evidence. |
| acknowledged | Transport acknowledged the input. Check the matching application response. |
| accepted | The device host accepted the task. Follow that ID, including after local cancellation. |
| task_state succeeded | The full program result was validated. Check programmed separately for a skip. |
| boot observed | An exact line was seen in a new observation window. Check application health independently. |
| running and released | Check application progress separately from processor and probe state. |

Steps have distinct commands, exact echoes, bodies and prompts. Use a
fresh correlation value where available. An unsolicited byte stream
cannot authenticate an application. Keep protocol interpretation in the
SDK. Programming handoff can lose early output even if the transport
reported no later gap. Keep missing markers unknown.

Both `--command` and step sends append one LF. Omit line endings.
A single bounded command can replace `--expect TEXT` with
`--expect-uint FIELD`. FIELD is an ASCII identifier of at most 64 bytes.
The entire normalized body must be one line of FIELD, an equals sign
and ASCII decimal digits fitting u64. Echo, prompt, negative marker,
acknowledgement, final barrier and cleanup checks still apply. Only
success returns the numeric `value`. It is a measurement, never proof of
application health on its own. Use a fresh command challenge and keep
other dynamic protocols in the SDK. The exact matcher and steps schema
have not changed.

A summary operation shares a monotonic timeout across its steps. Serial
cleanup has a separate three-second allowance. Receipt updates use the
existing directory lock. Summary clients yield while the lock is busy
for up to 250 ms per acquisition within the overall deadline. A busy
result does not authorize a retry. Do not run individual long waits and
a batch wait for the same tasks. They compete for the same host slots.

## Local evidence

Under the private LabDock state root, each `runs-v1/RUN_ID` holds one
atomic `record.json`. It contains versioned summary and detail plus a
digest of the data. The writer caps the data at 15 MiB. Keep the run
directory private. Completed raw captures have size and SHA-256 checks.
An index digest detects accidental changes. It cannot authenticate
untrusted evidence. Keep plans, layouts, raw logs, manifests, receipts,
addresses and task archives outside shared reports.

* `labdock run RUN_ID` reads local evidence without opening a board.
  Only use `--full` in a private context. A failed task can have a
  successful independent content check. Keep the failure, covered ranges,
  source and current content separate from execution history.
  Offline `job --verify` reports `covered_bytes` as the sum of supplied
  distinct, attributed range sizes, including any mismatches. Inspect
  content separately. For a validated successful multi-range archive,
  `job --archive` includes `verified_addresses` in journal order. It
  excludes unchanged ranges. Treat those layout details as private.
* A bounded observer stores `rx.bin` with a default 64 MiB limit.
  Set a larger approved `--log-limit` explicitly when needed. Boot
  capture uses a separate 64 MiB limit. A capture cursor binds a run,
  stream generation and byte offset. Request at most 49152 raw bytes
  with `--limit`. Validate gap, state and cursor before consuming them.
  A terminated or rotated stream cannot be joined across a gap.
* Stopping a query leaves its collector alone. Stopping a collector
  requests shutdown by its own run ID. Require terminal confirmation.
  A dead owner with an unfinished record indicates a gap.
* No automatic cleanup runs. Keep active, unknown and unresolved
  evidence, receipts and host journals. For this campaign retain closed
  run directories for at least 30 days. Before manual removal confirm
  release, resolution and any longer retention obligations. Never
  remove pending markers or restore consumed grants during cleanup.
