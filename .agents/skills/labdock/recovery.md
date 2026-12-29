# Recovery

Use `labdock run RUN_ID` to see the saved summary offline. Use `--full`
only in private. To collect existing tasks use `--json --summary jobs FILE`.
Supply an array of up to eight unique entries with endpoint, instance_id,
task_id and optional receipts directory. Check each state. Busy and pending
describe the query. Neither cancels a task. Use the original endpoint,
ID and receipts for follow-up.

With a trusted, independent evidence file use `--json --summary job ID
--verify FILE`. Bind instance_id, task_id, fingerprint, interface and
identity to the receipt. Include source and ranges with address, size,
sha256 and optional before digest. Resolve partial evidence separately.
Read covered_bytes and coverage independently of the original task_state.
A match does not establish write history. An offline multi-range archive
summary lists verified_addresses in event order, excluding skips.

## Recover without replay

Use `"$LABDOCK_BIN" --endpoint "$ENDPOINT" --json job "$TASK_ID" --receipts "$RECEIPTS" --wait`.
After restart, a physical service with `job_history` can confirm an earlier
successful program from the original receipt at the same endpoint. The CLI
checks the original instance and fingerprint. Dashboard history is only a
summary. Preserve the receipt on a stale instance or unknown outcome. Reconcile
against a trusted terminal archive or the private host journal using
`job "$TASK_ID" --receipts "$RECEIPTS" --archive "$ARCHIVE"` with the
original endpoint. For a multi-range journal include all
`UUID.range-INDEX-STATE` files. Verify one skip or one started and
verified pair per range in descending address order. On a pending board,
`observed_ranges` describes partial evidence only. Keep the original
receipt and resolve the board state independently. Do not retry a
write, step, reset or flash to find out whether it executed. Report the
observed result, missing proof and outstanding reservations. Redact secrets
and raw terminal content.
