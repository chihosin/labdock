---
title: Run LabDock on OpenWrt
description: Install the procd service with the LabDock installer, check USB devices and approve a workstation over SSH or in LuCI.
---

Connect boards to the router’s USB ports. Run the LabDock client on your workstation. On the router, procd manages the device host.

## Install on the router {#prepare}

Use an arm64 or x86_64 router with a Tailscale IPv4 address on `tailscale0`. Check for procd, curl, CA certificates, sha256sum, tar, cmp, ip and jsonfilter. Allow space in `/tmp` for extraction and on persistent storage for the executable and backup.

Run the installer as root **on the router**. It requires a [published stable release on GitHub](https://github.com/chihosin/labdock/releases).

```sh
curl -fsSL https://labdock.chihosin.ink/install.sh | sh -s -- --openwrt
```

`--openwrt` installs and enables the procd service. A fresh install listens on the router’s Tailscale address at port `48200` and adds the management page if LuCI is present. For a custom listener, see the [installation options](https://github.com/chihosin/labdock/blob/main/packaging/openwrt/README.md#install-or-upgrade-from-a-release).

## Check USB publication {#publish}

Inspect the local USB inventory on the router. The service automatically publishes eligible USB serial ports, including new arrivals. Discovery leaves ports closed.

```sh
/usr/lib/labdock/labdock discover
```

If USB is visible but the port is missing, check the kernel driver, `/sys/class/tty` and the device node. If discovery succeeds, check paused groups and the listener address. Avoid starting a second copy of `serve` on the router.

<figure class="screenshot">
  <a href="../../screenshots/luci-devices.webp" title="View full size">
    <picture>
      <source media="(max-width: 36rem)" srcset="../../screenshots/luci-devices-mobile.webp" width="852" height="1698">
      <img src="../../screenshots/luci-devices.webp" width="2012" height="986" loading="lazy" alt="LuCI Devices tab with all five USB serial interfaces online, idle and checked for publication.">
    </picture>
  </a>
  <figcaption>LuCI Devices (English translation). A check in the Publish column means paired clients can see the group. Idle means the port is free.</figcaption>
</figure>

## Approve pairing over SSH or in LuCI {#luci}

[Request pairing on the workstation](../host/#pair) and leave the request running. Check the source IP, computer name and pairing code before approving.

- **SSH**. Without LuCI, the owner can inspect and approve requests through the [private admin socket](https://github.com/chihosin/labdock/blob/main/packaging/openwrt/README.md#remote-terminal-management) at `/tmp/labdock-stage/admin.sock`.
- **LuCI**. Sign in again and open **Services → LabDock → Clients** (客户端). Viewing status requires read access. Approvals and console actions also need write access in `luci-app-labdock`.

<figure class="screenshot">
  <a href="../../screenshots/luci-clients.webp" title="View full size">
    <picture>
      <source media="(max-width: 36rem)" srcset="../../screenshots/luci-clients-mobile.webp" width="852" height="642">
      <img src="../../screenshots/luci-clients.webp" width="2012" height="570" loading="lazy" alt="LuCI Clients tab listing Bench Mac as paired and showing the Revoke action.">
    </picture>
  </a>
  <figcaption>LuCI Clients (English translation). After approval, check that the workstation shows Paired. The row shows the workstation’s address.</figcaption>
</figure>

Under **Devices → Console** (设备 → 控制台), join an active session as an observer. **Open and listen** (打开并监听) can open an idle port and reset the board. **Request input** (申请输入) asks for the writer role. Keep the tab active. The attachment expires after 12 seconds without polling.

## Maintain the service {#service}

Keep `/etc/labdock` across upgrades. The launcher reads `state/grants.json` there on startup. A default installation has no programming grants. `/tmp/labdock-stage` holds temporary uploads and the admin socket.

Before an upgrade, wait for leases and tasks to finish and [resolve pending receipts](../recovery/). As root, run `labdock update` or repeat the install command. The installer refuses to replace a busy service. Check the instance ID and inventory from the workstation afterwards.

For a [manual first install](https://github.com/chihosin/labdock/blob/main/packaging/openwrt/README.md#manual-first-install), [set up LuCI](https://github.com/chihosin/labdock/blob/main/packaging/openwrt/README.md#luci-management) separately. Follow the [manual upgrade and rollback steps](https://github.com/chihosin/labdock/blob/main/packaging/openwrt/README.md#upgrade-and-restore) for maintenance.
