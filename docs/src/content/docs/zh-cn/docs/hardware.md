---
title: 辨认开发板与接口
description: 从 USB 设备组找到串口和探针，区分接口身份、芯片型号与可用操作。
---

## 读取设备清单 {#identity}

在已配对工作站上用 `list` 读取主机发布的清单。要看本地 USB 设备，在设备主机上运行 `discover`。这两条命令都不会打开串口。

```sh
labdock --json list
```

1. 核对 `instance_id`、`fixture_only` 和 `draining`。实机操作前，确认连到目标主机的物理服务，且服务仍在接收请求。
2. 对照实际接线核对 `group_id` 和 `usb_path`。即使 `usb_functions` 同时显示 CDC、JTAG，也要分别找到对应的已发布接口。
3. 查看 `id`、`capabilities`、`state`、`discovery_state`、`operation`、`console` 和 `pending`。UART 和烧录使用串口 ID，调试使用探针 ID。控制台即使无人输入，串口也可能仍被占用。

<figure class="screenshot">
  <a href="../../../screenshots/interface.webp" title="查看原图">
    <img src="../../../screenshots/interface.webp" width="1694" height="492" loading="lazy" alt="Dashboard 接口详情显示 /dev/ttyACM0 位于集线器 1 的端口 2，设备提供 CDC 和 JTAG 功能。">
  </a>
  <figcaption>在仪表盘中选中接口后按 Enter。Functions 同时列出 CDC 和 JTAG，Type 显示本行对应的是串口（Serial）。</figcaption>
</figure>

使用别名时，包含离线项在内只能匹配一个接口。若 `identity_scope` 为 `attachment`，拔插后需要重新选择端口。调试和烧录要求 `strong_identity` 为真。即使能唯一识别转接器，也要单独确认所接的 MCU。

## 硬件支持范围 {#devices}

| 硬件 | 驱动和所需授权就绪后可用的操作 |
| --- | --- |
| USB 串口转接器 | 共享 UART、独占串口桥。控制线行为取决于实际接线。 |
| ESP32-C3、ESP32-C6 | USB Serial/JTAG、RISC-V 调试、GDB 和 ESP ROM 烧录。 |
| ESP32-S3 | Xtensa 快照、双核协调控制、GDB 和 ROM 烧录。先确认哪些核心正在运行。 |
| 搭载 nRF54L15 的 R2 | 批量传输模式 CMSIS-DAP、原生调试、GDB 和受控 RRAM 编程。已测试的探针没有 nRESET。 |

多种 ESP 芯片共用 `303a:1001`。复位、调试或烧录前请独立确认芯片型号及授权范围。单看 USB 功能无法确定这些信息。

## 核对操作权限 {#access}

使用[共享串口](../serial/)前，检查主机功能中是否有 `shared_console`。[调试](../debug/)和[烧录](../firmware/)前，请主机管理员检查[硬件授权](../grants/)。接口缺失或繁忙时，先[排查设备清单](../troubleshooting/#inventory)。
