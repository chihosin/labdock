---
title: 接入串口工具或控制复位
description: 为外部工具选择 PTY、原始 TCP 或 RFC 2217，区分串口控制与受管烧录。
---

串口桥让一个本地工具独占远端串口，不会生成 LabDock 烧录任务或回执。要校验写入结果并保留回执，使用[受管烧录](../firmware/)。

## 按工具选择串口桥 {#tool}

先结束[共享会话](../serial/#writer)，核对 `SERIAL_ID` 并确认可以打开端口。打开和关闭端口可能改变控制线电平，外部监视器也可能主动复位。按工具需要选择以下**一条**命令。

工具需要本地串口设备路径时，使用命令输出的 PTY 路径。此方式只转发数据。

```sh
labdock bridge serial "$SERIAL_ID" --pty
```

工具直接通过 TCP 传输原始字节时，使用命令输出的回环地址和端口。

```sh
labdock bridge serial "$SERIAL_ID"
```

工具需要控制 DTR 或 RTS 时，先确认主机提供 `serial_control`，再使用命令输出的 RFC 2217 地址。保持桥接进程运行，不要对外共享端点。

```sh
labdock bridge serial "$SERIAL_ID" --rfc2217
```

数据流中断或连接丢失会结束桥接。交还端口前，关闭本地工具并确认租约已释放。

## 选择远端传输方式 {#transport}

三种本地接口均支持 `--transport auto|tcp|quic`，默认值为 `auto`。官方安装包已包含 QUIC，新主机默认关闭。使用前请完成配对并在主机上启用 QUIC。自行编译时，两端都需添加 `--features quic`。核对与 TCP 相同端口的 UDP 权限，通常为 48200。配对、设备发现和共享控制台仍使用 TCP。

要让串口通道只使用 QUIC，可执行以下命令。

```sh
labdock bridge serial "$SERIAL_ID" --pty --transport quic
```

主机未提供 QUIC 时，自动模式直接使用 TCP。UDP 在 500 ms 内没有任何响应时，自动模式会新建一次经过认证的 TCP 连接。证书或认证失败会停止连接。开始请求串口后，LabDock 不再切换传输方式或重放写入。遇到 `delivery_unknown` 时，先核实设备状态。新建桥接时可用 `--transport tcp` 限定使用 TCP。

## 复位 ESP 开发板 {#reset}

仅在板卡型号、接线和具体操作都已确认且获准时使用。先结束桥接。自动接线模式对 `303a:1001` 选择原生 USB，其他设备选择 UART。请独立核对 MCU 和 EN、BOOT 接线。

需要复位一次并退出时，执行下列命令。复位后要继续监看时，将 `--action reset` 换为 `--reset`。

```sh
labdock serial "$SERIAL_ID" --action reset
```

单独获准进入下载模式时使用 `--action bootloader`。复位或切换模式后，独立检查新的应用输出或 ROM 响应。缺少确认时停止。接线和流控限制见 [ESP 串口控制协议](https://github.com/chihosin/labdock/blob/main/engineering/protocol/physical.md#esp-serial-control)。
