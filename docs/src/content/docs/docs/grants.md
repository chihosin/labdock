---
title: Authorize a hardware operation
description: Bind a device host grant to the correct serial identity and distinguish a probe action from a programming grant.
---

For the device host operator. Pairing gives a workstation access to published devices and management controls. The host also checks an operation-specific grant for physical debugging and programming. Confirm the operator, board, action, time window and recovery procedure before issuing one.

## Bind the board {#binding}

1. Run `labdock discover` locally on the host. Match the [serial interface](../hardware/#identity) to the physical board. Check the MCU and running firmware separately.
2. Use the canonical serial `id` as the key. Copy `serial_sha256` from the same discovery row. If the board lacks this digest or a strong identity, stop.
3. Give each operation a fresh, nonzero UUID. A grant file maps each selected board to one action. Keep the board's existing state and pending records.

This template is for a single ESP32-S3 dual-core snapshot. Replace every placeholder before use. The action requires both cores to be running and temporarily halts them.

```json
{
	"SERIAL_ID": {
		"grant": "FRESH_UUID",
		"serial_sha256": "LOCAL_DISCOVERY_DIGEST",
		"action": {"type": "s3_dual_snapshot"}
	}
}
```

## Load the grant on the host {#load}

Use the service account's existing private state directory, mode `0700`. Keep `grants.json` there as a regular file, mode `0600`. The file and directory must belong to the service account. Keep a copy of the previous configuration.

On an idle, stopped desktop host, include `--state-dir "$STATE" --grants "$STATE/grants.json"` in the approved [host command](../host/#host). Retain its binding and publication settings. [OpenWrt](../openwrt/#service) loads the file on startup. Wait for an approved restart window to apply changes.

On the workstation, inspect `labdock --json list` again. For the template above, find the probe in the same group with target `esp32s3` and capability `dual-snapshot`. Use that [probe ID for the snapshot](../debug/#snapshot).

## Programming requires a different action {#program}

Use the [physical image rules](https://github.com/chihosin/labdock/blob/main/engineering/protocol/physical.md#physical-firmware-inputs) for the exact target, ranges, previous contents and new digests. On a desktop host, supply `--staging-dir "$SCRATCH"` for uploads. Use a separate existing private directory. Neither directory may contain the other.

Look for `program_grant` on the serial row. [Check the plan](../firmware/#check) before a write. If the host has an unresolved reservation, [recover the earlier result](../recovery/) first. Replacing a grant does not resolve a pending operation.
