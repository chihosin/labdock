# Debugging

For an approved single operation use the exact target, core and operation
from the inventory. Read a compact result with `--json --summary debug ID
--target TARGET --once ACTION`. Preserve the run ID. A running CPU does
not establish application health. On a missing step or detach response,
stop and reconcile. Do not attach again to check. An interactive grant
requires the full client. Never read memory without separate authority.

- For simultaneous CDC and JTAG, open plain CDC first. Follow the
  [concurrency rules](https://github.com/chihosin/labdock/blob/main/engineering/protocol/physical.md#concurrent-cdc-and-jtag).
  A halt_only grant uses native `debug` with immediate detach. Verify the
  running state and a fresh application reply. Keep uncertain receipts.
- For S3, distinguish `dual-snapshot` from `dual`. The former uses
  `debug "$JTAG_ID" --target esp32s3 --once dual-snapshot` for immediate
  register capture. Interactive dual debugging requires the approved
  two-counter fixture, a `--grant` and no `--core`. Follow
  [coordinated S3 control](https://github.com/chihosin/labdock/blob/main/engineering/protocol/physical.md#coordinated-s3-control).
  Stop on an unexpected shell, missing heartbeat or changed USB fingerprint.
- For an authorized GDB session run
  `"$LABDOCK_BIN" --endpoint "$ENDPOINT" bridge debug "$PROBE_ID" --target "$TARGET" --grant "$GRANT"`.
  Confirm stop reason, target, core and detach policy. Use the matching
  local ELF. Verify expected running or held state after disconnect.
