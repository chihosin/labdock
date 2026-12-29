---
title: Plan, check and program firmware
description: Review exact byte ranges offline, check a host grant and submit one programming task with a private receipt.
---

If a write may already have started, [look up its receipt](#receipt) before doing anything else. For a new operation, confirm the board, current firmware, approved changes and recovery image with the operator.

## Review the image offline {#image}

Use `TARGET` for the confirmed chip and `IMAGE_SPEC` for a reviewed file. For example, `app.bin@0x10000` names a BIN and a physical offset. The correct offset depends on the approved layout. Set `PLAN` to a new file in a private directory.

```sh
labdock image --target "$TARGET" --plan "$PLAN" "$IMAGE_SPEC"
```

Compare `inputs` and each entry in `ranges` with the approved data. Check the address, size, SHA-256, padding and policy. The plan also records local paths. Retain the original files. LabDock reads them again at submission.

- ESP32-C3, C6 and S3 use BIN with an address or Intel HEX with physical offsets in the first 4 MiB. For a partial sector, supply a trusted `--preserve-from BIN@ADDRESS` base or a reviewed `--layout` with an explicit tail policy. Never invent bytes for a gap.
- R2 with nRF54L15 also accepts supported ARM ELF files. For a signed MCUboot application, follow the [R2 signature and slot rules](https://github.com/chihosin/labdock/blob/main/engineering/protocol/physical.md#r2). Parsing alone does not check a signature.

## Check against the host {#check}

Confirm the [paired host](../host/#profile) and [hardware grant](../grants/#program). Use the **serial** ID as `SERIAL_ID` and the approved `program_grant` UUID as `GRANT`. End conflicting sessions with their owners. The host must support `program_check`.

```sh
labdock --json --summary flash "$SERIAL_ID" --grant "$GRANT" --plan "$PLAN" --check
```

This sends metadata only. It neither uploads firmware nor reserves a board. Continue only with `status` of `succeeded` and `check` of `ready`. Save this result's `run` as `CHECK_RUN`. Resolve `blocked` or `unknown` before proceeding.

## Submit once {#submit}

**This command can overwrite firmware on the board.** Confirm explicit approval for this plan and set `RECEIPTS` to a private local directory. Keep the host, interface, plan and grant unchanged.

```sh
labdock --json --summary --selection "$CHECK_RUN" flash "$SERIAL_ID" --grant "$GRANT" --plan "$PLAN" --receipts "$RECEIPTS" --wait
```

Save `run` and `task_id` when present, even on failure. After the host accepts the upload, it can finish without the workstation. Stopping the wait does not cancel the task.

## Read the result {#receipt}

Use the original host, task ID and receipt directory. This query never resubmits the write.

```sh
labdock --json job "$TASK_ID" --receipts "$RECEIPTS" --wait
```

Check `state` in the task, or `task_state` in a summary. For `succeeded`, check `verification` and `programmed`. An ESP ROM digest uses `rom_md5` and an R2 readback uses `rram_readback`. A verified skip can leave `programmed` false. For multiple ranges, inspect each result.

Check fresh boot output and an application response separately. If anything remains uncertain, [recover the task](../recovery/) without repeating the write or switching to a bridge.
