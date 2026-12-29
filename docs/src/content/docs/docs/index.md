---
title: How LabDock works
description: Choose a device host, pair a workstation and find the right USB interface for each operation.
---

LabDock links your workstation to the bench over Tailscale. Leave boards connected at the bench while builds and long tests run elsewhere.

- **Workstation.** [Pair the client](./host/#pair) so scripts and agents can list devices, collect logs and use authorized debugging and programming operations.
- **Device host.** Run `labdock serve` on Linux, macOS or an [OpenWrt router with USB](./openwrt/). The host manages USB interfaces and programming tasks.
- **Monitoring.** Run [`labdock dashboard`](./dashboard/#inspect) in a paired terminal. If your agent supports mobile chat, ask the [agent on your workstation](./agent/#observe) for results from your phone.

<figure class="screenshot">
  <a href="../screenshots/dashboard.webp" title="View full size">
    <img src="../screenshots/dashboard.webp" width="2144" height="1122" loading="lazy" alt="LabDock Dashboard with five online devices, a selected ESP serial interface, task history and the connection log.">
  </a>
  <figcaption>Dashboard on a paired workstation. All five devices are online and idle. Screenshots use example addresses, names and IDs.</figcaption>
</figure>

## Choose a starting point {#start}

| Your setup | First result to look for |
| --- | --- |
| One computer, no board | [Run the local example](./start/) and see a five-byte echo. |
| A board on a desktop or router | [Start a desktop host](./host/) or [configure OpenWrt](./openwrt/). Check that the USB serial port appears. |
| A team with a running host | [Pair your workstation](./host/#pair) and [check the board](./hardware/#identity) before opening a port. |

In the [shared console lab](../demo/), two terminals exchange input control in a browser simulation. The local example runs a real client and server with simulated devices. Only a physical host can tell you which interfaces your board exposes.

## Choose the operation {#workflows}

A USB group can contain a serial port and a debug probe. Open [Dashboard](./dashboard/) and expand the group. Each published interface has its own ID.

| Goal | Use |
| --- | --- |
| Read a teammate's logs | Join the active [shared console](./serial/#join) by serial ID. |
| Check a shell reply or use a local tool | Use an idle serial port for [an exchange](./exchange/) or [a bridge](./bridge/). |
| Inspect the CPU | Check the [hardware grant](./grants/) and use the [probe ID](./debug/). |
| Program a board | Check the [plan and grant](./firmware/) against the serial ID. |
| A write lost its connection | Keep the original receipt and [query the task](./recovery/). |

## Automate a task {#automation}

Scripts can read [JSON events and summaries](./cli/#output). The [Agent Skill](./agent/) explains how to choose a target and when to stop. If a result is unclear, [check the last known state](./troubleshooting/) before sending anything else.

## Source and license {#license}

[LabDock source code](https://github.com/chihosin/labdock) and original documentation are licensed under [GPL-3.0-or-later](https://github.com/chihosin/labdock/blob/main/LICENSE). Copyright © 2026 Chiho Sin. Reused website code, fonts and icons retain their respective licenses. See the [website notices](https://labdock.chihosin.ink/notices.txt).
