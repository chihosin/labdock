---
title: Connect a serial tool or control reset
description: Choose a PTY, raw TCP or RFC 2217 bridge and distinguish serial line control from managed flashing.
---

A bridge gives one local tool exclusive use of a remote serial port. It creates no LabDock programming task or receipt. For a verified write, use [managed programming](../firmware/).

## Choose a bridge {#tool}

End the [shared session](../serial/#writer) first. Confirm the exact `SERIAL_ID` and permission to open the port. Opening and closing can pulse modem lines. An external monitor may also request a reset. Run **one** of the following commands.

For an application that expects a local serial device path, use the printed PTY path. This bridge forwards data only.

```sh
labdock bridge serial "$SERIAL_ID" --pty
```

For raw bytes over TCP, use the printed loopback address and port.

```sh
labdock bridge serial "$SERIAL_ID"
```

For a compatible tool that needs DTR or RTS, confirm `serial_control` and use the printed RFC 2217 URL. Keep the bridge running and its endpoint private.

```sh
labdock bridge serial "$SERIAL_ID" --rfc2217
```

A gap or disconnect ends the bridge. Close the local tool and verify that the lease has cleared before handing the port to another user.

## Choose the remote transport {#transport}

All three adapters accept `--transport auto|tcp|quic`. The default is `auto`.
Official packages include QUIC. New hosts have it disabled by default.
Pair the client and enable QUIC on the host. For custom builds, compile
both ends with `--features quic`. Check the UDP policy for the host's TCP
port, usually 48200.
Pairing, discovery, and shared consoles still require TCP.

To require QUIC for the serial channel, use the following command.

```sh
labdock bridge serial "$SERIAL_ID" --pty --transport quic
```

If the host has no offer, auto uses TCP immediately. If UDP stays silent
for 500 ms, auto makes one authenticated TCP connection. Certificate or
authentication errors stop the attempt. After a serial request starts,
LabDock never switches transports or replays a write. On `delivery_unknown`,
check the device before issuing any further command. For a fresh TCP-only
bridge, use `--transport tcp`.

## Reset an ESP board {#reset}

Only use these actions on a known board with confirmed wiring and approval for the exact action. Stop the bridge first. Automatic wiring selects native USB for `303a:1001` and UART otherwise. Verify the actual MCU and EN/BOOT connections.

To pulse reset once and exit, use the following command. To monitor after a reset, use `--reset` in place of `--action reset`.

```sh
labdock serial "$SERIAL_ID" --action reset
```

For separately approved entry into download mode, use `--action bootloader`. Verify a fresh application marker or ROM response independently. If an acknowledgement is missing, stop. See [ESP serial control](https://github.com/chihosin/labdock/blob/main/engineering/protocol/physical.md#esp-serial-control) for wiring and flow control limits.
