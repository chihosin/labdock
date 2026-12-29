---
title: 断线后找回烧录结果
description: 查询原始烧录任务，在服务重启后核对回执，离线比对独立证据。
---

**不要再次提交烧录。** 如果主机已经接受上传，即使客户端离线也能继续执行。保留原回执目录、端点、任务 ID 和本地运行 ID。主机上的任务日志及未完成标记也要保留。

## 找到并查询原任务 {#query}

如果只记得摘要里的 `run`，先用 [`labdock run`](../agent/#records) 查找 `task_id`。运行 ID 对应一次本地 CLI 调用，任务 ID 对应主机上的烧录任务。

将 `ENDPOINT` 设为原来的数字地址和端口，`TASK_ID` 和 `RECEIPTS` 取自原提交。如果当时使用默认回执目录，在同一账户下可省略 `--receipts` 参数。

```sh
labdock --endpoint "$ENDPOINT" --json --summary job "$TASK_ID" --receipts "$RECEIPTS" --wait
```

| 结果 | 后续操作 |
| --- | --- |
| `task_state` 为 `succeeded` | 核对[校验和跳过写入的情况](../firmware/#receipt)，再独立验证启动及应用状态。 |
| `failed` 或 `interrupted` | 保留回执，查明哪些范围发生变化。部分写入可能已完成。 |
| 超时、预留未解除或送达状态不明 | 停止后续变更，与主机管理员核对原任务。 |

## 服务重启后 {#restart}

在原端点上，支持 `job_history` 的实机主机可以根据本地回执确认之前成功的任务。客户端会核对原实例和指纹。仪表盘历史只提供摘要。若主机无法确认，保留两端记录。

<figure class="screenshot">
  <a href="../../../screenshots/task.webp" title="查看原图">
    <img src="../../../screenshots/task.webp" width="1694" height="492" loading="lazy" alt="上一实例的 nRF54L15 任务详情显示写入和回读校验成功，尚未确认启动。">
  </a>
  <figcaption>在仪表盘按 2，选中带 ↶ 的历史任务后按 Enter。图中回读校验已通过，Boot 一栏提示仍需单独检查启动状态。</figcaption>
</figure>

有可信的最终结果文件或私有主机日志时，先制作回执目录的**副本**。`--archive` 可能更新副本。下面的命令只离线读取本机文件，端点用来核对原提交的身份。

```sh
labdock --endpoint "$ENDPOINT" --json --summary job "$TASK_ID" --receipts "$COPY" --archive "$ARCHIVE"
```

多段 ESP 任务要保留所有 `UUID.range-INDEX-STATE` 日志文件。按地址从高到低逐段核对，每段应为 `unchanged`，或依次为 `started`、`verified`。未决任务的 `observed_ranges` 只提供部分证据。详见[多段写入协议](https://github.com/chihosin/labdock/blob/main/engineering/protocol/physical.md#disjoint-esp-images)。

## 比对独立证据 {#verify}

`--verify` 只用于独立取得的可信 JSON 文件。文件中的 `instance_id`、`task_id`、`identity`、`fingerprint` 和 `interface` 必须与回执一致。提供 `source` 和 `ranges` 数组，每段包含 `address`、`size`、`sha256`，以及可选的变更前摘要 `before`。

```sh
labdock --endpoint "$ENDPOINT" --json --summary job "$TASK_ID" --receipts "$RECEIPTS" --verify "$PROOF"
```

即使退出码非零，也要对照 `task_state` 检查 `coverage`、`covered_bytes` 和 `content`。字节相符无法说明何时写入，也无法说明开发板是否启动。

## 批量等待已有任务 {#batch}

准备一个私有 JSON 数组，最多包含 8 个不同任务。每项需要 `endpoint`、`instance_id` 和 `task_id`。有原始本地回执目录时，通过 `receipts` 指定。

```sh
labdock --json --summary jobs "$MANIFEST"
```

即使查询失败，也按清单顺序逐项读取 `jobs[].state`。查询显示 `busy` 或 `pending` 时，该任务仍需确认。
