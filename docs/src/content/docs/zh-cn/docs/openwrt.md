---
title: 在 OpenWrt 上托管开发板
description: 检查 procd 服务和 USB 驱动，在 LuCI 中批准工作站并管理串口。
---

USB 设备由路由器管理。工作站运行 LabDock 客户端，LuCI 通过 rpcd 管理路由器上的服务。

## 准备路由器 {#prepare}

使用打包的系统服务时，路由器需为 arm64 或 x86_64，具备 root 权限和 procd，且 `tailscale0` 已取得 Tailscale IPv4 地址。确认 `/tmp` 能容纳解压文件，持久化存储能放下程序及备份。

使用[所选版本的安装器](https://github.com/chihosin/labdock/blob/main/packaging/openwrt/README.md#install-or-upgrade-from-a-release)，或按[首次手动安装步骤](https://github.com/chihosin/labdock/blob/main/packaging/openwrt/README.md#manual-first-install)操作。全新系统安装默认在 `48200` 端口启动服务，已有 LuCI 时会添加管理页。仅用户安装不会配置系统服务。

## 核对 USB 发布状态 {#publish}

在路由器上执行本地发现，对照**服务 → LabDock** 中的设备清单。服务自动发布符合条件的 USB 串口，包括新接入的设备。发现操作不会打开串口。

```sh
labdock discover
```

如果有 USB 设备却没有串口，检查内核驱动、`/sys/class/tty` 和设备节点。如果本地能找到串口，再核对暂停的设备组和监听地址。请勿在路由器上重复启动 `serve`。

## 在 LuCI 配对并查看串口 {#luci}

1. 安装后重新登录 LuCI。查看状态需要读权限，审批和控制台操作还需要写权限。
2. [在工作站上发起配对](../host/#pair)，在**客户端**页核对来源和配对码再批准。没有 LuCI 时，主机管理员可用[私有管理套接字](https://github.com/chihosin/labdock/blob/main/packaging/openwrt/README.md#remote-terminal-management)。
3. 在**设备 → 控制台**中以观察者身份加入已有会话。**打开并监听**会打开空闲串口，可能使开发板复位。**申请输入**可请求输入权。保持标签页活跃，停止轮询 12 秒后连接会失效。

## 维护服务 {#service}

升级时保留 `/etc/meshbus-labdock`。启动脚本会读取该目录里的 `state/grants.json`，默认安装不提供烧录授权。`/tmp/meshbus-labdock-stage` 用于暂存上传文件和放置管理套接字。

升级前等待租约和任务结束，先[核对未确认的回执](../recovery/)。服务繁忙时安装器会拒绝替换。重启后从工作站检查新的实例 ID 和设备清单。
