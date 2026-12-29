---
title: Run LabDock on OpenWrt
description: Check the procd service, compare local discovery with publication and approve a workstation in LuCI.
---

The router owns the USB devices. Use the LabDock CLI on your workstation. LuCI manages the existing service through rpcd.

## Prepare the router {#prepare}

For the packaged service, use an arm64 or x86_64 router with root access, procd and a working Tailscale IPv4 address on `tailscale0`. Check free space in `/tmp` for extraction and on persistent storage for the executable and backup.

Use the [installer for the selected release](https://github.com/chihosin/labdock/blob/main/packaging/openwrt/README.md#install-or-upgrade-from-a-release) or follow the [manual first install](https://github.com/chihosin/labdock/blob/main/packaging/openwrt/README.md#manual-first-install). A fresh system install starts the service on port `48200` and adds the management page when LuCI is present. A user-only install skips service setup.

## Check publication {#publish}

On the router, compare local discovery with **Services → LabDock**. The service automatically publishes eligible USB serial ports, including new arrivals. Discovery leaves the ports closed.

```sh
labdock discover
```

If USB is visible but the port is missing, check the kernel driver, `/sys/class/tty` and the device node. If discovery succeeds, check paused groups and the listener address. Avoid starting a second copy of `serve` on the router.

## Pair and watch in LuCI {#luci}

1. Sign in again after installation. Viewing status needs read access. Approvals and console actions also need write access.
2. [Request pairing on the workstation](../host/#pair). Under **客户端**, compare the source and code before approval. Without LuCI, the owner can use the [private admin socket](https://github.com/chihosin/labdock/blob/main/packaging/openwrt/README.md#remote-terminal-management).
3. Under **设备 → 控制台**, join an active session as an observer. **打开并监听** can open an idle port and reset the board. **申请输入** requests the writer role. Keep the tab active. The attachment expires after 12 seconds without polling.

## Maintain the service {#service}

Keep `/etc/meshbus-labdock` across upgrades. The launcher reads `state/grants.json` there on startup. A default installation has no programming grants. `/tmp/meshbus-labdock-stage` holds temporary uploads and the admin socket.

Before an upgrade, wait for leases and tasks to finish. [Resolve pending receipts](../recovery/) first. The installer refuses to replace a busy owner. After a restart, check the new instance ID and inventory from the workstation.
