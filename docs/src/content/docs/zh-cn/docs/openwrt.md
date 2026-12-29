---
title: 在 OpenWrt 上托管开发板
description: 用官网脚本安装 LabDock 的 procd 服务，核对 USB 设备，再通过 SSH 或 LuCI 批准工作站配对。
---

把开发板接到路由器的 USB 接口。在开发机上运行 LabDock 客户端，路由器上的 procd 负责管理设备主机。

## 在路由器上安装 {#prepare}

使用 arm64 或 x86_64 路由器，确认 `tailscale0` 已取得 Tailscale IPv4 地址。系统需要 procd、curl、CA 证书、sha256sum、tar、cmp、ip 和 jsonfilter。为 `/tmp` 中的解压文件和持久化存储中的程序及备份预留空间。

在**路由器上**以 root 身份运行官网脚本。脚本需要 [GitHub Releases](https://github.com/chihosin/labdock/releases) 上已有公开的稳定版。

```sh
curl -fsSL https://labdock.chihosin.ink/install.sh | sh -s -- --openwrt
```

`--openwrt` 安装并启用 procd 服务。首次安装时，服务默认监听路由器 Tailscale 地址的 `48200` 端口。已安装 LuCI 时，脚本还会添加管理页。需要指定监听地址时，请看[安装选项](https://github.com/chihosin/labdock/blob/main/packaging/openwrt/README.md#install-or-upgrade-from-a-release)。

## 核对 USB 发布状态 {#publish}

在路由器上检查本机 USB 清单。服务会自动发布符合条件的 USB 串口，包括新接入的设备。发现操作不会打开串口。

```sh
/usr/lib/labdock/labdock discover
```

如果有 USB 设备却没有串口，检查内核驱动、`/sys/class/tty` 和设备节点。如果本地能找到串口，再检查暂停的设备组和监听地址。请勿在路由器上重复启动 `serve`。

<figure class="screenshot">
  <a href="../../../screenshots/luci-devices.webp" title="查看原图">
    <picture>
      <source media="(max-width: 36rem)" srcset="../../../screenshots/luci-devices-mobile.webp" width="852" height="1698">
      <img src="../../../screenshots/luci-devices.webp" width="2012" height="986" loading="lazy" alt="LuCI 设备页中的 5 个 USB 串口均在线、空闲，且已勾选发布。">
    </picture>
  </a>
  <figcaption>LuCI 设备页（英文译图）。勾选 Publish 表示已向配对客户端发布该设备组，Idle 表示端口空闲。</figcaption>
</figure>

## 通过 SSH 或 LuCI 批准配对 {#luci}

[在工作站上发起配对](../host/#pair)，保持请求运行。核对来源地址、计算机名和配对码后再批准。

- **SSH**。没有 LuCI 时，主机管理员可通过[私有管理套接字](https://github.com/chihosin/labdock/blob/main/packaging/openwrt/README.md#remote-terminal-management) `/tmp/labdock-stage/admin.sock` 查看并批准请求。
- **LuCI**。重新登录，打开**服务 → LabDock → 客户端**。查看状态需要读权限，审批和控制台操作还需要 `luci-app-labdock` 的写权限。

<figure class="screenshot">
  <a href="../../../screenshots/luci-clients.webp" title="查看原图">
    <picture>
      <source media="(max-width: 36rem)" srcset="../../../screenshots/luci-clients-mobile.webp" width="852" height="642">
      <img src="../../../screenshots/luci-clients.webp" width="2012" height="570" loading="lazy" alt="LuCI 客户端页显示 Bench Mac 已配对，右侧提供撤销操作。">
    </picture>
  </a>
  <figcaption>LuCI 客户端页（英文译图）。批准后检查工作站是否显示 Paired。此处列出的是工作站地址。</figcaption>
</figure>

在 LuCI 的**设备 → 控制台**中可旁观已有会话。**打开并监听**会打开空闲串口，可能使开发板复位。**申请输入**可请求输入权。保持标签页活跃，停止轮询 12 秒后连接会失效。

## 维护服务 {#service}

升级时保留 `/etc/labdock`。启动脚本会读取该目录里的 `state/grants.json`，默认安装不提供烧录授权。`/tmp/labdock-stage` 用于暂存上传文件和放置管理套接字。

升级前等待租约和任务结束，先[核对未确认的回执](../recovery/)。以 root 身份运行 `labdock update` 或重新执行安装命令。服务繁忙时安装器会拒绝替换。完成后，从工作站检查实例 ID 和设备清单。

若采用[首次手动安装](https://github.com/chihosin/labdock/blob/main/packaging/openwrt/README.md#manual-first-install)，需另行[配置 LuCI](https://github.com/chihosin/labdock/blob/main/packaging/openwrt/README.md#luci-management)。后续请按[手动升级与回滚步骤](https://github.com/chihosin/labdock/blob/main/packaging/openwrt/README.md#upgrade-and-restore)维护。
