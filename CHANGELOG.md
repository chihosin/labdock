# Changelog

## Unreleased

- Standardize the package, Skill, installation and state directories, OpenWrt
  service, LuCI integration, and v1 signature domain on `labdock`.
- Attribute original LabDock work to Chiho Sin under GPL-3.0-or-later and
  retain the applicable third-party notices.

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

For device-specific limits see [hardware coverage](README.md#hardware-coverage).
Review journal compatibility before downgrading a host.
