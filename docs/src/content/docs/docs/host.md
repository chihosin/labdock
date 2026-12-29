---
title: Start a host and pair a workstation
description: Publish the intended USB ports, confirm the pairing request and select the correct host profile.
---

If a teammate already runs the host, [start at pairing](#pair). For a router, follow the [OpenWrt service guide](../openwrt/). For a new desktop host, [install LabDock](../start/#channels) on both machines. Confirm that they can reach each other over Tailscale. Use matching client and host versions. For source builds, use the same commit.

## On the device host {#host}

Plug the board into the Linux or macOS host. Inspect the local USB inventory without opening a port. Note the interface ID, USB path and board label.

```sh
labdock discover
```

Set `HOST_IP` to the host's numeric Tailscale IPv4 address on **both** machines. Without `--bind` the host normally listens on loopback. Choose **one** publication mode.

**Selected interfaces.** In a terminal, press **Space** to select each port, **R** to rescan and **S** to start. For unattended manual selection, supply `--select`, `--publish` or `--config`.

```sh
labdock serve --bind "$HOST_IP:48200" --mode manual
```

**All eligible USB serial ports.** The default mode also publishes devices plugged in later. Use it only when those devices may be shared with every paired computer. Leave the terminal open.

```sh
labdock serve --bind "$HOST_IP:48200"
```

## On the workstation {#pair}

Pair only a trusted computer. Each paired computer can use published devices, change publication, manage other clients and restart LabDock. Debugging and programming require [hardware grants](../grants/).

```sh
labdock pair "$HOST_IP"
```

1. Keep the request open. The default port is `48200`. If the host uses another port, pass the numeric address and port together.
2. Within 120 seconds, compare the source address, computer name and code with the request on the host. In the host terminal press **4**, select the request, then press **A** and **Y**. On OpenWrt, [approve over SSH or in LuCI](../openwrt/#luci).
3. Wait for the workstation to report success. The server hostname normally becomes the local profile name. To choose names at pairing, add `--name lab` for the profile or `--client-name "Bench Mac"` for the workstation label.

## Confirm the profile {#profile}

```sh
labdock hosts
```

<figure class="screenshot">
  <a href="../../screenshots/hosts.webp" title="View full size">
    <img src="../../screenshots/hosts.webp" width="1104" height="548" loading="lazy" alt="Output of labdock hosts with Bench Mac paired to Lab Hub and lab selected as the default profile.">
  </a>
  <figcaption>Use the local profile name (lab) with --profile. The host lists this computer under its client name (Bench Mac).</figcaption>
</figure>

The first paired host becomes the default. For a single command, replace `lab` with the saved profile name below. Check the endpoint and [inspect the USB group](../dashboard/#inspect).

```sh
labdock --profile lab --json list
labdock --profile lab dashboard
```

The remaining guides assume the correct default host. Run `labdock use lab` to change the default, or keep passing `--profile lab` before the command. A different endpoint needs its own profile name.
