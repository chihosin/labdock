---
title: LabDock 工作原理
description: 了解设备主机和工作站各自负责什么，按场景选择入门路径和操作接口。
---

LabDock 通过 Tailscale 连接开发机与实验台。板卡留在原地，编译和测试可以在另一台机器上进行。

- **开发机**[配对后](./host/#pair)，脚本和 Agent 就能读取设备清单、采集日志，并按授权调试或烧录。
- **设备主机**运行 `labdock serve`，管理 USB 接口和烧录任务。可用 Linux 或 macOS 电脑，也可用[带 USB 的 OpenWrt 软路由](./openwrt/)。
- **查看进展**时，在已配对的终端运行 [`labdock dashboard`](./dashboard/#inspect)。如果支持手机对话，还可以向[开发机上的 Agent](./agent/#observe) 询问结果。

<figure class="screenshot">
  <a href="../../screenshots/dashboard.webp" title="查看原图">
    <img src="../../screenshots/dashboard.webp" width="2144" height="1122" loading="lazy" alt="LabDock 终端仪表盘显示 5 个在线设备、选中的 ESP 串口、任务历史和连接日志。">
  </a>
  <figcaption>工作站配对后，仪表盘显示 5 个设备都在线且空闲。截图中的地址、名称和 ID 均为示例值。</figcaption>
</figure>

## 选择入门路径 {#start}

| 你手边有什么 | 第一步要看到什么 |
| --- | --- |
| 只有一台电脑 | [在本机试用](./start/)，收到模拟串口返回的 5 个字节。 |
| 开发板接在电脑或路由器上 | [启动桌面主机](./host/)或[配置 OpenWrt](./openwrt/)，确认 USB 串口出现在清单里。 |
| 团队已有设备主机 | [配对工作站](./host/#pair)，打开端口前先[核对开发板](./hardware/#identity)。 |

在[串口体验](../demo/)中，可以用浏览器模拟两个终端交接输入权。本机试用会启动真实的客户端和服务端，设备由软件模拟。实机提供哪些接口，要看连接开发板的主机清单。

## 选择操作和接口 {#workflows}

一组 USB 设备可能同时包含串口和调试探针。在[终端仪表盘](./dashboard/)展开设备组，每个已发布的接口都有自己的 ID。

| 目的 | 使用哪一项 |
| --- | --- |
| 和同事一起看日志 | 用串口 ID 加入已有的[共享控制台](./serial/#join)。 |
| 检查命令回复或接入外部工具 | 选择空闲串口，执行[命令收发](./exchange/)或建立[串口桥](./bridge/)。 |
| 检查处理器状态 | 核对[硬件授权](./grants/)，用[探针 ID 调试](./debug/)。 |
| 烧录固件 | 用串口 ID [核对写入计划和授权](./firmware/)。 |
| 烧录中途断线 | 保留原始回执，[查询原任务](./recovery/)。 |

## 自动执行任务 {#automation}

脚本可读取 [JSON 事件和摘要](./cli/#output)。[Agent Skill](./agent/) 帮助助手选择目标、判断何时停止。结果不明确时，先[排查上一次操作](./troubleshooting/)，避免重复发送。

## 源码与许可 {#license}

[LabDock 源码](https://github.com/chihosin/labdock)和原创文档采用 [GPL-3.0-or-later](https://github.com/chihosin/labdock/blob/main/LICENSE) 许可。版权所有 © 2026 Chiho Sin。网站复用的代码、字体和图标保留各自的许可，详见[网站声明](https://labdock.chihosin.ink/notices.txt)。
