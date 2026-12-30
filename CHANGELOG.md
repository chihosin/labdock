# Changelog

## Unreleased

- Add opt-in QUIC for paired serial bridges, a local LuCI switch, and
  per-connection transport diagnostics. Official packages include QUIC.
  New hosts keep it disabled until the operator enables it. Existing
  profiles and task receipts keep their formats.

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
