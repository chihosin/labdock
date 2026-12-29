---
title: Troubleshoot a remote bench
description: Isolate pairing, publication, busy ports, missing replies and unresolved programming tasks without replaying an operation.
---

If a flash, reset or command might have run, keep the identifiers and original output. Resolve that attempt before repeating any operation that could change the board.

## Pairing times out or authentication fails {#pairing}

1. On the host, check the listener address. A plain `labdock serve` listens on loopback. Remote pairing needs the host's Tailscale IPv4 and the correct port.
2. Check the request on the host or in LuCI within the [pairing window](../host/#pair). A missing approval or expired code leaves the workstation unpaired.
3. On the workstation, compare `labdock hosts` with the intended endpoint. If profiles have similar names, pass the exact `--profile` before the verb.

<figure class="screenshot">
  <a href="../../screenshots/luci-overview.webp" title="View full size">
    <picture>
      <source media="(max-width: 36rem)" srcset="../../screenshots/luci-overview-mobile.webp" width="852" height="636">
      <img src="../../screenshots/luci-overview.webp" width="2012" height="614" loading="lazy" alt="LuCI Overview showing a running service, its endpoint, instance ID and five published interfaces.">
    </picture>
  </a>
  <figcaption>LuCI Overview (English translation). Compare Endpoint with the address and port in the workstation’s profile. The address shown here is an example.</figcaption>
</figure>

If the request reaches the host but pairing or authentication fails, compare `labdock --version` on both machines. For source builds, check the commits too, since different builds can report the same version. Both ends must use the same signing domain, `labdock/v1`. Check that the running host loaded the matching binary and verify the [state directory](../cli/#files) on each machine.

## An interface is missing or busy {#inventory}

| Observation | Check next |
| --- | --- |
| Missing from local `discover` | Inspect the cable, USB driver and serial device node on the host. |
| Present locally, missing from `list` | Confirm the host profile, manual selection and [paused groups](../dashboard/#manage). |
| JTAG appears only in `usb_functions` | Check [probe publication and grants](../grants/#load). |
| `busy` with no writer | Read `operation` and `console`. [Join a live session](../serial/#join) if allowed. Leave a bridge or task with its owner. |
| `identity_changed` or `stale` | Recheck the [physical board and instance](../hardware/#identity). Stop using the old selection. |

## A command has no clear reply {#reply}

After `application_timeout`, read the saved run and check the exact echo, full reply, prompt whitespace and baud rate. With `unattributed`, unexpected bytes may have arrived. For `delivery_unknown`, the device may have acted. Never resend automatically. See [reply matching](../exchange/#reply).

## Programming stopped reporting progress {#flash}

A client timeout leaves the host task independent. Use [the original receipt](../recovery/#query). If a reservation remains pending, preserve the host journal. A service restart, new grant or serial bridge cannot establish the outcome of the earlier write.
