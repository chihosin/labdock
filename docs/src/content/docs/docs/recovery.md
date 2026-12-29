---
title: Recover a programming result
description: Query the original task, check a receipt after a restart and compare independent evidence offline.
---

**Do not submit the write again.** If the host accepted the upload, it can finish while the client is disconnected. Keep the original receipt directory, endpoint, task ID and local run ID. Preserve the host journal and any pending marker.

## Locate the task {#query}

Use [`labdock run`](../agent/#records) if you only have a summary's `run`. Look for `task_id`. A local run ID identifies a CLI invocation. The task ID identifies the programming operation on the host.

Set `ENDPOINT` to the original numeric address and port. Set `TASK_ID` and `RECEIPTS` from that submission. If it used the default receipt directory, omit `--receipts` on the same account.

```sh
labdock --endpoint "$ENDPOINT" --json --summary job "$TASK_ID" --receipts "$RECEIPTS" --wait
```

| Result | Next action |
| --- | --- |
| `task_state` is `succeeded` | Check [verification and skipped writes](../firmware/#receipt), then independently check boot and application health. |
| `failed` or `interrupted` | Preserve the receipt and determine which ranges changed. Some writes may have completed. |
| Timeout, pending reservation or unknown delivery | Stop further changes. Reconcile the original task with the host operator. |

## After a service restart {#restart}

At the original endpoint, a physical host with `job_history` can confirm an earlier successful result against the local receipt. The client checks the prior instance and fingerprint. Dashboard history alone is a summary. If the host cannot confirm the task, preserve both sides of the record.

<figure class="screenshot">
  <a href="../../screenshots/task.webp" title="View full size">
    <img src="../../screenshots/task.webp" width="1694" height="492" loading="lazy" alt="Task details from a previous instance show a successful nRF54L15 write and readback, with boot unconfirmed.">
  </a>
  <figcaption>In Dashboard, press 2, select a history row (↶) and press Enter. This task passed readback verification. The Boot field shows that startup still needs a separate check.</figcaption>
</figure>

For a trusted terminal result file or a private host journal, work on a **copy** of the receipt directory. `--archive` can update that copy. The endpoint identifies the original submission. This command reads local files offline.

```sh
labdock --endpoint "$ENDPOINT" --json --summary job "$TASK_ID" --receipts "$COPY" --archive "$ARCHIVE"
```

For multiple ESP ranges, keep every `UUID.range-INDEX-STATE` journal file. In descending address order, expect `unchanged` or `started` followed by `verified` for each range. A pending task's `observed_ranges` gives partial evidence only. See the [range protocol](https://github.com/chihosin/labdock/blob/main/engineering/protocol/physical.md#disjoint-esp-images).

## Compare independent evidence {#verify}

Use `--verify` only with trusted, independently obtained JSON. Match `instance_id`, `task_id`, `identity`, `fingerprint` and `interface` to the receipt. Include a `source` and a `ranges` array with `address`, `size`, `sha256` and an optional `before` digest per range.

```sh
labdock --endpoint "$ENDPOINT" --json --summary job "$TASK_ID" --receipts "$RECEIPTS" --verify "$PROOF"
```

Even on a nonzero exit, read `coverage`, `covered_bytes` and `content` alongside `task_state`. Matching bytes do not establish when they were written or whether the board booted.

## Wait for several tasks {#batch}

Prepare a private JSON array with up to eight distinct entries. Each needs `endpoint`, `instance_id` and `task_id`. Add `receipts` for the original local directory when available.

```sh
labdock --json --summary jobs "$MANIFEST"
```

Read each `jobs[].state` in manifest order, even on failure. A `busy` or `pending` query leaves that task unresolved.
