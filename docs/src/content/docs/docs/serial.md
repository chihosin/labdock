---
title: Share a serial console
description: Join a running UART session, hand over keyboard input and recover observation after a USB disconnect.
---

A shared console connects to the board's UART. Everyone sees incoming bytes, including anything the board echoes. Only one participant can type at a time.

## Join or open a session {#join}

On the paired workstation, [check the inventory](../hardware/#identity). Confirm `shared_console` and set `SERIAL_ID` to the published serial ID. Read `operation` and `console.session` before choosing a command.

**A teammate already has a session.** Use `--watch` to join without opening the port. If the session ends before you join, this command fails. If you only have permission to watch, stop there.

```sh
labdock serial "$SERIAL_ID" --watch
```

**You can open the port.** Opening or closing a port can change DTR or RTS and reset some boards. `--monitor` opens an idle port or joins a shared session. It leaves input unclaimed by you. Dashboard **M** has the same opening behavior.

```sh
labdock serial "$SERIAL_ID" --monitor
```

For a new session, the automatic host defaults to 115200 baud, 8N1. To request a different supported speed, add `--baudrate` to the monitor command. A watcher inherits the session's settings.

## Hand over input {#writer}

Practice the [handoff in your browser](../../demo/). The simulation models `lab status` and `lab echo` from the [ESP32-S3 example shell](https://github.com/chihosin/labdock/blob/main/tools/lab/s3-shell/README.md). On real hardware, use commands supported by the installed firmware.

In the full-screen terminal, check **Writer** and your mode. When **Watching**, press **W** to take free input or request it. A request expires after 30 seconds. In **Interactive** mode, letters go to the board. Use the prefixed keys in either mode.

| Keys | Effect |
| --- | --- |
| **Ctrl+T**, **W** | Take, request, cancel a request or release your input. |
| **Ctrl+T**, **Y** or **N** | The writer accepts a handoff or declines it. |
| **Ctrl+T**, **H** | Read recent output. Page with **K** and **J**, then press **Space** to return. |
| **Ctrl+]** | Detach. **Ctrl+C** sends an interrupt to the board while you hold input. |

Releasing input leaves it free. To transfer it directly, confirm the requester and accept with **Y** after **Ctrl+T**. Check the live prompt before typing.

## Catch up after a gap {#reconnect}

If the host advertises `console_replay`, add `--replay` to `--watch` for up to 16 KiB of earlier output. The last participant leaving clears this history. A historical prompt can be stale.

After a reported USB loss, the shared CLI and Dashboard wait up to 15 seconds for the same strongly identified interface on the same service instance. A watcher waits for someone else to reopen the port. Recovery starts in observation mode. Check the session and prompt again. Bytes during the gap may be missing. Never resend an uncertain command.

End the shared session before an exclusive [command exchange](../exchange/) or [serial bridge](../bridge/).
