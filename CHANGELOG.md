# Changelog

## v0.2.0

- Choose `auto`, `tcp` or `quic` with `labdock bridge serial --transport`.
  Official builds include QUIC. Hosts keep it off by default. Enable it
  in LuCI or with `--serial-quic` on a headless host.
- In auto mode, a paired bridge uses TCP when the host offers no QUIC
  or the UDP probe stays silent for 500 ms. Authentication errors stop
  the attempt. A bridge never switches transports after sending the
  serial request.
- After the first local input, closing the PTY interrupts blocked output.
  A stop signal also interrupts the write. The bridge reports
  `local_delivery_incomplete` for undelivered output or `delivery_unknown`
  if a serial acknowledgement is still pending.
- QUIC bridges wait up to one second for the peer to acknowledge the end
  of the stream. If the bridge reports `close_unconfirmed`, check fresh
  inventory before reopening the port.
- Set `LABDOCK_SERIAL_TRACE` to a private directory to collect bounded
  [connection diagnostics](engineering/protocol/serial-timing.md) for
  PTY, raw TCP and RFC 2217 bridges.
- Pairing, discovery and shared consoles still use TCP. Existing profiles
  and task receipts keep their formats.

## v0.1.0

Initial release for macOS, Linux and OpenWrt on arm64
and x86_64.

- One Rust CLI for device hosting, pairing, shared serial consoles, GDB,
  native debugging and verified firmware jobs.
- Dashboard, terminal host controls and optional LuCI integration.
- Stable, Main and Nightly installation, explicit version checks, upgrades and
  removal with pairing data and task receipts preserved.
- Optional offline installation of the matching Agent Skill.
- Upgrade checks for active work and incomplete tasks, verified rollback
  copies and recovery of a retained OpenWrt configuration.
- English and Chinese guides with a shared serial console demo.
- Original LabDock work by Chiho Sin under GPL-3.0-or-later, with
  third-party notices and corresponding source included.

### Compatibility with development builds

The package, Skill, installation and state directories, OpenWrt service,
LuCI integration and v1 signature domain now use `labdock`. If you tried
a build from before the rename, back up your state and receipts first.
The new paths do not import previous state automatically. Upgrade the host
and clients together and pair them again.

For device-specific limits see [hardware coverage](README.md#hardware-coverage).
Review journal compatibility before downgrading a host.
