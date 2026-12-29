---
title: Manage devices and clients
description: Inspect USB groups without opening a port, control publication and review tasks from Dashboard.
---

## Inspect a USB group {#inspect}

After [pairing](../host/#profile), run Dashboard on the workstation. Refreshing the list leaves ports closed. **M** can open an idle port immediately and reset a board. For inspection, use **Enter**.

```sh
labdock dashboard
```

<figure class="screenshot">
  <a href="../../screenshots/dashboard.webp" title="View full size">
    <img src="../../screenshots/dashboard.webp" width="2144" height="1122" loading="lazy" alt="LabDock Dashboard with five online devices, a selected ESP serial interface, task history and the connection log.">
  </a>
  <figcaption>Use the arrow keys to select a device. Four entries share the same name here. Check the interface ID and USB tree on the right to tell them apart.</figcaption>
</figure>

| Key | Result |
| --- | --- |
| **1** or **D** | Focus devices. Press **/** to filter and **Space** to expand a group. |
| **Enter** on an interface | Show the ID, USB route and interface details. |
| **2** or **T** | Focus tasks. Select a task and press **Enter** for its result. |
| **3** or **L** | Inspect events. Displayed times use UTC on this terminal. |
| **4** | Open client management. |
| **?** | Show shortcuts for the current view. |

A group can list USB functions that have no published interface. Check the [actual ID and capabilities](../hardware/#identity). To join an existing console without opening a port, use [`--watch`](../serial/#join).

## Change labels or publication {#manage}

Press **E** to edit the alias and board name. **Tab** changes fields, **Enter** saves and **Esc** cancels. Labels leave IDs and hardware grants intact.

In **MANAGE**, press **P** then **Y** to pause or enable the whole USB group. Active leases block changes. A paused group disappears from ordinary inventory. The pause survives restart and reconnection under the same stable ID. On a router use [LuCI](../openwrt/#luci).

## Review access {#clients}

A paired workstation can approve another computer. Check the request ID, name, source and code with the requester. In **Clients**, select the matching request and press **A** then **Y**. **D** rejects a pending request or revokes an existing pairing. Check active work first. Revocation disconnects that computer.

To review the same list in a terminal, run the following command. `labdock unpair lab` only removes the local credential for profile `lab`.

```sh
labdock clients
```

## Leave or restart {#exit}

**Q** detaches Dashboard. In the host terminal, **Q** starts draining new work. Press **Q** again when idle to stop. An authorized restart with **X** then **Y** affects LabDock alone. Active work, draining or unresolved reservations block restart. Confirm a new instance ID afterward.

The history symbol **↶** marks an earlier task summary. Use the [original receipt](../recovery/) to confirm a programming outcome.
