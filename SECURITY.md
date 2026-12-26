# Security policy

Use [private vulnerability reporting](https://github.com/chihosin/labdock/security/advisories/new)
when enabled. If it is unavailable, request a private contact from the
maintainer without posting details. Do not put private material in issues
or pull requests.

Include the affected version, platform, impact and a minimal reproduction
using a synthetic device where possible. Remove Tailscale addresses, USB
serial numbers, pairing material, keys, firmware, grants and task receipts.

LabDock assumes a trusted workstation and an approved network. Every
paired client has management access. Restrict access to the host and
its state directory. Revoke a lost workstation from an authorized client
or the host. Never expose a debug bridge or the owner socket publicly.

Use reviewed release assets and verify checksums before installation.
The maintainer reviews reports against the current stable version and
active release candidates.
