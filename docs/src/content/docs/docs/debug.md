---
title: Debug with JTAG or GDB
description: Check a one-time ESP32-S3 snapshot grant or attach a local GDB client with a separate interactive grant.
---

## Check the probe {#prepare}

Find the probe in the correct [USB group](../hardware/#identity). Match its target, action and core to the [host grant](../grants/). Confirm the expected firmware and the state required after detach. Halting a CPU can trigger a watchdog or disrupt radio timing.

If you also need serial output, check the [CDC and JTAG rules](https://github.com/chihosin/labdock/blob/main/engineering/protocol/physical.md#concurrent-cdc-and-jtag) first. Only some operations allow overlap. Open ordinary CDC first. Starting a new serial port during debug can pulse control lines.

## Capture both ESP32-S3 cores {#snapshot}

Set `JTAG_ID` to the published probe ID. Confirm both cores are running and the operator has issued an unused `s3_dual_snapshot` grant. The optional check compares inventory metadata before attaching.

```sh
labdock --json --summary debug "$JTAG_ID" --target esp32s3 --once dual-snapshot --check
```

Stop if `check` differs from `ready`. A ready result reserves nothing. With approval for this capture, run the following command **once**. The CLI obtains the grant ID from the probe row.

```sh
labdock debug "$JTAG_ID" --target esp32s3 --once dual-snapshot
```

The host halts both cores, reads registers and resumes them without waiting for a remote decision. Check `released`, both ID codes and zero steps. Verify a fresh application response separately. If release is unclear, keep the result and ask the owner to reconcile it before any new attachment.

An interactive S3 `dual` session requires a different grant and the matching two-counter test firmware. See [coordinated S3 control](https://github.com/chihosin/labdock/blob/main/engineering/protocol/physical.md#coordinated-s3-control).

## Connect local GDB {#gdb}

Use an interactive grant that permits GDB. Prepare the matching ELF and target-specific GDB first. Set `PROBE_ID`, `TARGET` and `GRANT` from the approved session. For a grant tied to one core, also supply the required `--core`.

```sh
labdock bridge debug "$PROBE_ID" --target "$TARGET" --grant "$GRANT"
```

Keep the bridge open. In GDB with the local ELF loaded, replace `PORT` with the printed loopback port.

```text
target remote 127.0.0.1:PORT
```

Check the stop reason and core before acting. Follow the grant's detach policy and confirm the final running or held state. A `halt_only` grant permits native immediate detach only.
