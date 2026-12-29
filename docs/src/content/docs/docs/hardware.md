---
title: Identify the board and interface
description: Map USB groups to serial and debug IDs and check which operations each target supports.
---

## Read the inventory {#identity}

On the paired workstation, use `list` for the host's published inventory. Run `discover` on the device host to see local USB devices. Neither command opens the port.

```sh
labdock --json list
```

1. Check `instance_id`, `fixture_only` and `draining`. For real work, confirm a physical service on the intended host that is accepting requests.
2. Match `group_id` and `usb_path` to the expected connection. `usb_functions` can show CDC and JTAG together. Look for a separate published row for each operation.
3. Read `id`, `capabilities`, `state`, `discovery_state`, `operation`, `console` and `pending`. Use the serial ID for UART and programming. Use the probe ID for debugging. A free console writer can coexist with an active serial lease.

<figure class="screenshot">
  <a href="../../screenshots/interface.webp" title="View full size">
    <img src="../../screenshots/interface.webp" width="1694" height="492" loading="lazy" alt="Dashboard Inspector showing a serial interface at /dev/ttyACM0 on hub 1, port 2. The device advertises CDC and JTAG.">
  </a>
  <figcaption>Press Enter on a Dashboard row to inspect it. Functions lists both CDC and JTAG, but Type identifies the selected interface as Serial.</figcaption>
</figure>

An alias must resolve to one interface, including offline entries. When `identity_scope` is `attachment`, select the port again after unplugging it. Debugging and programming require `strong_identity`. Even a strongly identified adapter cannot identify the MCU wired to it.

## Hardware coverage {#devices}

| Hardware | Available paths with the required driver and grant |
| --- | --- |
| USB serial adapter | Shared UART and exclusive serial bridge. Check actual modem line wiring. |
| ESP32-C3, ESP32-C6 | USB Serial/JTAG, RISC-V debugging, GDB and ESP ROM programming. |
| ESP32-S3 | Xtensa snapshots, coordinated dual-core control, GDB and ROM programming. Check which cores are running. |
| R2 with nRF54L15 | Bulk CMSIS-DAP, native debug, GDB and controlled RRAM programming. The tested probe lacks nRESET. |

Several ESP models use `303a:1001`. Confirm the chip independently before reset, debug or programming. A USB function alone cannot establish the target or the operator's authorization.

## Check access {#access}

For [shared serial](../serial/), look for `shared_console` in host features. For [debugging](../debug/) and [programming](../firmware/), ask the host operator to check the [grant](../grants/). If a row is absent or busy, [diagnose the inventory](../troubleshooting/#inventory).
