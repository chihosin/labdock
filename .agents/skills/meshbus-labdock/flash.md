# Programming

Keep plans private. Review the chip, each affected interval, source
and final digest, approved layout, grant and recovery material. Do not
guess erased bytes or fill a gap between ranges. Only load a trusted plan.
For a supplied plan, skip image creation. Check its inputs and ranges
against the approval. The check below validates the file and target,
including identity, occupancy and grant. No separate list is needed.
Verify support for all required operations before writing.

```sh
labdock image --target "$TARGET" --plan "$PLAN" "$SPEC"
labdock --profile "$HOST" --json --summary flash "$ID" --grant "$GRANT" --plan "$PLAN" --check
labdock --profile "$HOST" --json --summary --selection "$CHECK_RUN" flash "$ID" --grant "$GRANT" --plan "$PLAN" --wait
```

Use BIN@ADDRESS, HEX or supported ARM ELF. Supply `--preserve-from BIN@ADDRESS`
for a trusted sector base. A reviewed ESP layout can instead specify each
range and explicit tail policy via `--layout FILE`. Never infer that policy.

A check sends metadata only. Use its run ID as CHECK_RUN only when ready.
Unknown and blocked both require resolution. A ready check cannot reserve
a board. The write rechecks all inputs. If an authorized handoff is
available, add `--boot "EXACT LINE"` to the write. A gap can hide early
boot bytes. A new boot line does not prove the application is healthy.
Require task_state succeeded, the expected verification, programmed or
a confirmed skip, and boot observed when requested. For an independent
authorized counter query, pin the successful flash run (not the check).

```sh
labdock --profile "$HOST" --json --summary --selection "$FLASH_RUN" serial "$ID" --strong-id --command "$QUERY" --expect-uint count --end '> '
```

Supply no line ending. Check status, value and cleanup. If any stage is
unknown, stop before the next action.
Keep the original receipt. Never switch to a bridge or another backend
to retry. See [recovery](recovery.md).
