---
title: 启动设备主机并配对工作站
description: 选择要发布的 USB 串口，核对配对请求，确认工作站使用的主机配置。
---

如果同事已经启动了主机，直接[配对工作站](#pair)。路由器请用 [OpenWrt 服务指南](../openwrt/)。新搭建桌面主机时，先在两端[安装 LabDock](../start/#channels)，确认两台机器能通过 Tailscale 互通。建议客户端和主机使用同一版本，源码构建时选用同一提交。

## 在设备主机上选择串口 {#host}

将开发板接到 Linux 或 macOS 主机。在主机上查看本机 USB 清单，记下接口 ID、USB 路径和板卡标签。这一步不会打开串口。

```sh
labdock discover
```

在**两端**把 `HOST_IP` 设为设备主机的 Tailscale IPv4 数字地址。省略 `--bind` 时，主机默认监听回环地址。按共享范围选择下面**一种**模式。

**只共享指定接口。**在终端里按**空格**勾选串口，按 **R** 重新扫描，按 **S** 启动。无人值守的手动模式需要提供 `--select`、`--publish` 或 `--config`。

```sh
labdock serve --bind "$HOST_IP:48200" --mode manual
```

**共享所有符合条件的 USB 串口。**默认的自动模式也会发布之后接入的设备。只有所有已配对计算机都可以访问这些设备时才使用。保持主机终端运行。

```sh
labdock serve --bind "$HOST_IP:48200"
```

## 在工作站上发起配对 {#pair}

只配对可信的计算机。每台已配对计算机都能访问已发布设备、更改发布范围、管理其他客户端及重启 LabDock。调试和烧录还需要[硬件授权](../grants/)。

```sh
labdock pair "$HOST_IP"
```

1. 保持请求运行。默认端口为 `48200`，主机使用其他端口时需一并传入地址和端口。
2. 在 120 秒内，核对主机上显示的来源地址、计算机名和配对码。在主机终端按 **4**，选中请求，依次按 **A**、**Y**。OpenWrt 管理员可[通过 SSH 或 LuCI 批准](../openwrt/#luci)。
3. 等待工作站报告配对成功。本地配置名默认取自主机名。发起配对时，可以加 `--name lab` 自定配置名，或加 `--client-name "Bench Mac"` 自定主机看到的工作站名称。

## 确认正在使用的主机 {#profile}

```sh
labdock hosts
```

<figure class="screenshot">
  <a href="../../../screenshots/hosts.webp" title="查看原图">
    <img src="../../../screenshots/hosts.webp" width="1104" height="548" loading="lazy" alt="labdock hosts 输出显示 Bench Mac 已与 Lab Hub 配对，默认配置名为 lab。">
  </a>
  <figcaption>使用 --profile 时填写本地配置名（图中的 lab）。主机的客户端列表显示的是这台工作站的名称（Bench Mac）。</figcaption>
</figure>

首台配对成功的主机会成为默认主机。将下面的 `lab` 换成已保存的配置名，单次指定主机。核对地址后[检查 USB 设备组](../dashboard/#inspect)。

```sh
labdock --profile lab --json list
labdock --profile lab dashboard
```

后续指南假设默认主机正确。可用 `labdock use lab` 切换默认主机，也可继续在子命令前加 `--profile lab`。不同地址的主机需要不同的配置名。
