---
title: 使用 JTAG 或 GDB 调试
description: 检查 ESP32-S3 单次快照授权，或使用独立的交互授权连接本地 GDB。
---

## 核对探针 {#prepare}

在正确的 [USB 设备组](../hardware/#identity)里找到探针。将目标、动作和核心与[主机授权](../grants/)逐项比对。确认当前固件及退出时应保留的状态。暂停 CPU 可能触发看门狗或影响无线通信时序。

如果还要看串口输出，先核对 [CDC 和 JTAG 并发条件](https://github.com/chihosin/labdock/blob/main/engineering/protocol/physical.md#concurrent-cdc-and-jtag)。只有部分操作允许并发，且要先打开普通 CDC。调试期间新开串口可能改变控制线电平。

## 读取 ESP32-S3 双核快照 {#snapshot}

将 `JTAG_ID` 设为已发布的探针 ID。确认两个核心都在运行，并有未使用的 `s3_dual_snapshot` 授权。可先用以下命令核对清单元数据，该步骤不会连接探针。

```sh
labdock --json --summary debug "$JTAG_ID" --target esp32s3 --once dual-snapshot --check
```

`check` 不是 `ready` 时停止。预检不会预留设备。确认本次快照已获准后，下面的命令**只执行一次**。CLI 会从探针行读取授权 ID。

```sh
labdock debug "$JTAG_ID" --target esp32s3 --once dual-snapshot
```

主机短暂停下两个核心，读取寄存器后直接恢复，无需等待远端指令。检查 `released`、两个 ID 码和零步进结果。另行检查应用是否有新的响应。释放状态不明时保留结果，请主机管理员先核查，避免再次连接。

S3 的 `dual` 交互会话需要另一种授权和配套的双计数器测试固件。详见 [S3 双核协调控制](https://github.com/chihosin/labdock/blob/main/engineering/protocol/physical.md#coordinated-s3-control)。

## 连接本地 GDB {#gdb}

确认交互授权允许 GDB。先准备与固件匹配的 ELF 和适用的 GDB。根据授权填写 `PROBE_ID`、`TARGET` 和 `GRANT`。限定单核的会话还要按授权提供 `--core`。

```sh
labdock bridge debug "$PROBE_ID" --target "$TARGET" --grant "$GRANT"
```

保持桥接进程运行。在已加载本地 ELF 的 GDB 中，将 `PORT` 替换为输出的回环端口。

```text
target remote 127.0.0.1:PORT
```

操作前检查停机原因和核心。按授权的退出策略断开，确认最终是运行还是保持暂停。`halt_only` 授权仅允许原生客户端立即分离。
