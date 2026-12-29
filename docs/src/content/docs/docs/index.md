---
title: How LabDock works
description: Choose a device host, pair a workstation and find the right USB interface for each operation.
---

Leave the board plugged into a **device host**. It runs `labdock serve`, opens USB devices and owns each programming task. Run the same executable on your **workstation** to see the inventory, join a console or submit a task. The two machines communicate over Tailscale.

## Choose a starting point {#start}

| Your setup | First result to look for |
| --- | --- |
| One computer, no board | [Run the local example](./start/) and see a five-byte echo. |
| A board on a desktop or router | [Start a desktop host](./host/) or [configure OpenWrt](./openwrt/). Check that the USB serial port appears. |
| A team with a running host | [Pair your workstation](./host/#pair) and [check the board](./hardware/#identity) before opening a port. |

The [ESP32-S3 demo](../demo/) runs in the browser. The local example runs a real client and server with simulated devices. Only a physical host can tell you which interfaces your board exposes.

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
