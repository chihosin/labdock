---
title: 规划、预检并烧录固件
description: 离线审核写入范围，与主机授权比对，提交一次烧录任务并保留私有回执。
---

如果写入可能已经开始，先[查询原始回执](#receipt)。新任务开始前，与操作者确认板卡、现有固件、批准的变更和回滚镜像。

## 离线核对镜像 {#image}

将 `TARGET` 设为确认过的芯片型号，`IMAGE_SPEC` 设为已审核的输入。例如 `app.bin@0x10000` 表示 BIN 文件和物理偏移，实际偏移以审核过的布局为准。将 `PLAN` 指向私有目录内一个尚不存在的文件。

```sh
labdock image --target "$TARGET" --plan "$PLAN" "$IMAGE_SPEC"
```

对照批准的内容检查 `inputs` 和每个 `ranges` 条目。核对地址、大小、SHA-256、填充量及填充策略。计划还包含本机路径，请保留原文件，提交时 LabDock 会重新读取。

- ESP32-C3、C6 和 S3 使用带地址的 BIN，或带物理偏移的 Intel HEX，范围在前 4 MiB 内。涉及部分扇区时，需提供可信的原扇区镜像 `--preserve-from BIN@ADDRESS`，或用已审核的 `--layout` 明确尾部策略。不要自行填补空隙。
- 搭载 nRF54L15 的 R2 还接受受支持的 ARM ELF 文件。签名 MCUboot 应用请按 [R2 签名和分区要求](https://github.com/chihosin/labdock/blob/main/engineering/protocol/physical.md#r2)核对。单纯解析文件不会验证签名。

## 对照主机授权预检 {#check}

核对[配对主机](../host/#profile)和[硬件授权](../grants/#program)。将 `SERIAL_ID` 设为**串口** ID，将 `GRANT` 设为已批准的 `program_grant` UUID。与使用者协商结束冲突会话。主机需要支持 `program_check`。

```sh
labdock --json --summary flash "$SERIAL_ID" --grant "$GRANT" --plan "$PLAN" --check
```

此步骤只发送元数据，不上传固件，也不占用开发板。只有 `status` 为 `succeeded` 且 `check` 为 `ready` 时才继续。将本次结果的 `run` 记为 `CHECK_RUN`。遇到 `blocked` 或 `unknown` 时先排查原因。

## 只提交一次 {#submit}

**以下命令可能改写开发板上的固件。** 确认本次写入计划已获明确批准，将 `RECEIPTS` 指向本机私有目录。保持主机、接口、计划和授权与预检时一致。

```sh
labdock --json --summary --selection "$CHECK_RUN" flash "$SERIAL_ID" --grant "$GRANT" --plan "$PLAN" --receipts "$RECEIPTS" --wait
```

即使命令失败，也要保存返回的 `run` 和 `task_id`。主机接受上传后，即使工作站断开也能继续执行。结束等待不会取消任务。

## 查询原始回执 {#receipt}

使用原主机、任务 ID 和回执目录。此查询不会再次提交写入。

```sh
labdock --json job "$TASK_ID" --receipts "$RECEIPTS" --wait
```

原始任务看 `state`，摘要看 `task_state`。值为 `succeeded` 时仍需确认 `verification` 和 `programmed`。ESP ROM 摘要校验为 `rom_md5`，R2 回读校验为 `rram_readback`。内容已匹配而跳过写入时，`programmed` 可为假。多段任务需逐段检查。

另行检查新的启动输出和应用回复。结果仍不确定时，[继续核查原任务](../recovery/)，不要重复写入或改用串口桥重试。
