# Delivery and rollback

## GitHub Releases

Use a GitHub.com repository with Actions enabled and public release assets
for anonymous curl installs. The **same command upgrades** a managed installation.

```sh
curl -fsSL https://labdock.chihosin.ink/install.sh | sh
```

For a prerelease, an exact version or a rollback to a compatible build, use
the tag-specific installer. For example, replace `v1.2.3` below with the
desired release. Check state compatibility before downgrading a host.

```sh
curl -fsSL https://github.com/chihosin/labdock/releases/download/v1.2.3/install.sh | sh
```

The installer selects the OS and CPU automatically. It pins the asset URL
to its own tag and checks the embedded SHA-256 before executing a binary or
extracting a package. The website bootstrap is trusted via HTTPS. It verifies the selected installer before running it.
For separate verification, download the assets, check `SHA256SUMS` against
a trusted copy, then run `sha256sum -c SHA256SUMS` (macOS uses
`shasum -a 256 -c SHA256SUMS`). There is no independent release signature
or Apple notarization step. The installer in the source tree is a template
for local builds. Use the **release asset** for downloads.

| System | arm64 | x86_64 |
| --- | --- | --- |
| macOS | `labdock-macos-arm64` | `labdock-macos-x86_64` |
| Linux (static musl) | `labdock-linux-arm64` | `labdock-linux-x86_64` |
| OpenWrt (procd, optional LuCI) | `labdock-openwrt-arm64.tar.gz` | `labdock-openwrt-x86_64.tar.gz` |

### CLI updates

Run installation commands on the machine you intend to change. They
reject remote selectors. `labdock update --check --json` reports `current`,
`target`, `channel` and `available` without executing an installer.

```sh
curl -fsSL https://labdock.chihosin.ink/install.sh | sh -s -- --channel main
labdock update --channel nightly --check
labdock update --channel nightly
labdock update
labdock update --channel stable
```

An explicit switch may downgrade. Plain updates follow the installed
channel without downgrading. Development executables encode their channel,
Actions run, attempt and full commit in the prerelease version. A rollback
restores the corresponding channel. Use `--version` for a specific published
version tag, including an RC. Version tags and channels are mutually exclusive.

Stable resolves GitHub Latest via `SHA256SUMS` and pins the installer to
the version in the source archive name. Main and Nightly use the website's
`channels/main.json` and `channels/nightly.json`. Each pins a version and
installer SHA-256. The installer verifies the selected platform asset.
Clients need no GitHub API access or token. Checksums and scripts depend
on the distribution hosts. For scripts, review the bootstrap before use.

```sh
curl -qfsSL --proto '=https' --proto-redir '=https' -o install.sh \
  https://labdock.chihosin.ink/install.sh &&
  sh install.sh
```

### Prepare a release

Use the [workflow](../.github/workflows/release.yml) on a pull request,
main or a manual run first. Inspect the release artifact. Protect version tags against deletion and movement.
The two rolling prereleases require mutable attachments. Do not apply
repository-wide release immutability to these channels.

A successful upstream main push publishes its packaged artifacts under
`main-builds`. Scheduled runs at 18:23 UTC and manual runs with `nightly`
selected on main update `nightly-builds`. Neither becomes Latest. Every
attachment uses the build tag as a filename prefix. Download the complete
set for one build and strip that prefix before checking its SHA256SUMS.
Pages switches the indexes after the publisher verifies all uploads.
Only an exact public index match permits cleanup of older builds.
If a deployment fails, rerun Pages on main with `publish` selected.
An ordinary manual LabDock builds run only rehearses the release.

Set Cargo.toml, Cargo.lock and CHANGELOG.md to the intended version.
Review the candidate and its four build jobs before pushing the matching
tag from main. Never use a development build identifier as a version tag.

A push of a reviewed `vMAJOR.MINOR.PATCH` tag creates a **draft**.
Suffixes such as `-rc.1` mark a prerelease. Two Linux jobs run the locked Rust tests
and exercise the CLI on ARM64 and x86_64. Two Linux jobs cross-compile
macOS executables without running them. The package job checks the CPU
and static Linux linkage, packages the same executables for OpenWrt,
and tests installation with local downloads. Only the draft job for tag
pushes can write releases. It checks the tag commit and all checksums.

Before publishing manually, inspect the notes, source, installer URLs,
assets and `SHA256SUMS`. Ensure a prerelease stays out of Latest. Test
the exact tag installer after publication. Select Latest only for the
intended stable version. Never reuse a release tag.

### macOS builds and local checks

PRs, Main, Nightly and version tags use the same Ubuntu build matrix.
All four release executables include the `quic` feature. A new host
keeps its UDP listener off until the operator enables it. Linux builds
use the native musl compiler wrapper from `musl-tools` for ring.
The two Darwin jobs use Rust LLD, the pinned Zig wheel and
[the project’s Darwin imports](darwin/). The text stubs list the system
libraries and symbols LabDock imports. The C declarations cover the locked
hidapi backend. The binaries use the real macOS frameworks at runtime.
No Apple SDK or Mac runner is required by Actions.

To reproduce a Darwin build on Linux, prepare the probe sources as described
below, use the workflow's Rust toolchain and set the desired release version.

```sh
target=aarch64-apple-darwin  # or x86_64-apple-darwin
rustup target add "$target"
python3 -m pip install --target "$PWD/target/tools" --no-deps --only-binary=:all: \
  --require-hashes -r packaging/darwin/requirements.txt
PATH="$PWD/target/tools/ziglang:$PATH" packaging/darwin/build.sh "$target"
```

On a development Mac, check out the reviewed commit and use an authenticated
GitHub CLI to check a trusted Main, Nightly, manual main or tag build.

```sh
python3 packaging/check_macos.py RUN_ID
```

The helper fetches only the Mac's architecture, checks the Actions archive
digest, CPU, embedded version and ARM64 signature integrity, then runs CLI
and installation checks in a temporary home. Record the reported run ID,
commit, architecture and executable SHA-256. Compare that digest with the
corresponding release checksum when checking a published build. Local checks
do not block CI. The helper rejects PR and fork artifacts.

When updating hidapi, review the imports and declarations. Run
`cargo fetch --locked` and the packaging tests on a Mac with Xcode command
line tools. The local test compares the HID object files built with the
project declarations and the installed SDK for both CPUs.

### Corresponding source and notices

Use Python 3.11 or newer and the Rust version pinned in the workflow.
Run `python3 packaging/probes.py` before the first Cargo command and after
checkout changes. The script verifies the two 0.32.0 archive hashes, applies
the [patches](../patches/) with Git and prepares ignored Cargo path dependencies
in `.local/probes/`. It prefers the archive's `crates/` directory and local caches.
Use `--offline` to forbid downloading missing crates from crates.io.
Use `--check` to compare the complete trees with the expected patched sources
without downloading or replacing them. Edit patches, never generated files.

After `cargo fetch --locked`, assemble the four executables from
a clean checkout. Set `TAG` to the intended tag, including the leading v.
For a private local rehearsal with untracked inputs add `--worktree`
to the assembly command. Never use that switch in CI.

```sh
python3 packaging/release.py --repo chihosin/labdock --tag "$TAG" --source binaries --output dist
python3 packaging/smoke_release.py dist "$TAG"
```

The `labdock-<version>-source.tar.gz` asset contains project files,
the locked build and installation scripts, both probe patches, the embedded Skill, the Rust
standard library notices and the original Cargo archives under `crates/`.
The archive includes the unmodified MPL-2.0 serialport source.
`THIRD-PARTY-NOTICES.txt` lists direct, transitive and build dependencies
across all four targets and the GNU/Linux build hosts. It also includes
the musl notice. The binary includes probe-rs and its
Espressif plugin. Their locked archives include target descriptions and
flash algorithms. The build script serializes every family from that registry
separately. The binary includes all families. B01 and probe operations decode
only the requested families, without external files.
[The workspace license](LICENSE-APACHE) comes from
[probe-rs at the packaged revision](https://github.com/probe-rs/probe-rs/blob/48f5e4d53c690a1d40c2454033c6f785b4f4f95c/LICENSE-APACHE).
The package script uses this text for specific versions declaring
Apache-2.0 that omit the license file. Review the list in
[sources.py](sources.py), target data and embedded algorithms before
distributing a dependency update. The upstream CC13XX, CC26XX, CC23XX
and CC27XX target data includes build paths in three precompiled flash
algorithms. The private path check accepts only exact copies of those
instruction blocks at the recorded offsets. It still rejects any local path
outside those blocks. LabDock does not grant access to these targets.

To build the CLI from the extracted project, set `LABDOCK_RELEASE_VERSION`
to the release version without the leading v. Run `python3 packaging/probes.py --offline`, then
`cargo build --locked --release --features quic --bin labdock`. Cargo resolves dependencies
through its normal registry and cache. The supplied archives are the
corresponding sources. They do not replace Cargo's index. A clean machine
needs network access to populate Cargo or a previously prepared cache.

## Internal offline delivery

Use `python3 packaging/bundle.py --name labdock-local-1 --verify` to check
a previously built local pair. The bundle format below is separate from
the flat GitHub Release assets.

## User installation

Run [install.sh](../install.sh) from the checkout. Use a trusted local
build or pin the SHA-256 of the package's SHA256SUMS from an independent
record. For an HTTPS mirror, serve the bundle with its directory layout
intact. Use one of the following sources.

```sh
sh install.sh --binary target/release/labdock
sh install.sh --bundle target/labdock-local-1 --sha256 "$SUMS_SHA256"
sh install.sh --url "$BUNDLE_URL" --sha256 "$SUMS_SHA256"
```

For a trusted installer URL, `curl -fsSL "$INSTALLER_URL" | sh -s -- --url "$BUNDLE_URL" --sha256 "$SUMS_SHA256"`
works without a checkout. The internal bundle builder below produces
macOS and Linux ARM64 directories. A mirror can also provide
`macos-x86_64/labdock` and `linux-x86_64/labdock` with matching checksums.
Use the release installer directly for flat GitHub assets.

Each executable lives in `~/.local/share/labdock/releases/<sha256>/labdock`.
The installer verifies the binary before atomically switching `current`.
It refuses to overwrite an unrelated `~/.local/bin/labdock`. To roll back,
rerun the installer with the prior verified bundle. Stop an idle service
and launch it through the installed entry point to load the selected version.
Profiles, credentials, host data and task receipts stay under
`${XDG_STATE_HOME:-$HOME/.local/state}/labdock` unless overridden.
OpenWrt procd uses its existing system paths.

### Remove an installation

Run `labdock uninstall` from the installed entry point. For a desktop
install, first stop any local host when idle. Removal checks the managed
link and limits cleanup to binaries matching their directory hashes.
An upgrade keeps the selected version and the immediately previous one.
Reinstalling the selected version leaves the previous one available.
For [OpenWrt](openwrt/README.md#remove-and-reinstall), uninstall also
stops and disables the idle service. All modes preserve private state.

## Build and verify

Start in the repository root on Apple silicon with Rust 1.100.1, the
aarch64-unknown-linux-musl target, the locked Cargo cache, otool, LLVM
readelf and Python 3. Prepare the probe sources as above. Run serially.

```sh
python -m unittest discover -s packaging
python packaging/bundle.py --readelf /opt/homebrew/opt/llvm/bin/llvm-readelf
python packaging/bundle.py --verify
(cd target/delivery && shasum -a 256 -c SHA256SUMS)
target/delivery/macos-arm64/labdock --version
```

For another build, pass the same new --name to build and verify. The tool
creates a new directory under target. The manifest records the compiler,
Cargo.lock digest, the digest of the sorted Rust source and build inputs,
and each executable. The Linux file must pass the static ARM64 ELF check.
The macOS file must be an ARM64 executable linked only to OS libraries.
Each platform needs one file named labdock. The lab observer, Docker, Python
and build tools are outside the runtime package.

Keep the SHA256SUMS digest in a trusted record separate from the package.
Verify that digest before checking the payload. The hashes alone do not
authenticate an unknown publisher. licenses.tsv lists package metadata by
target including build dependencies. Review notices, source obligations and
distribution terms before shipping, including serialport 4.10.1 (MPL-2.0).
The candidate has no publication signature, release tag or SDK registration.

## Isolated staging

1. Follow the [hardware testing rules](../CONTRIBUTING.md#hardware-tests).
   Notify the operator. Confirm host, exclusive devices, source peer and
   assigned window. Use a new private directory and umask 077.
2. Transfer only linux-arm64/labdock. Match its SHA-256 to the trusted
   manifest before execution. Set mode 0700. Check --version with an empty
   PATH. Keep the previous installation and all its files intact.
3. Use explicit device selection
   with a fresh port and no grants. Check instance, allowlist, inventory,
   owner and state. Stop on unexpected devices or changes. Check one allowed
   serial exchange only on a known fixture. Leave unqualified actions off.
4. Drain and remove the isolated listener as described below. Retain
   evidence privately. An approved persistent installation needs protected
   nonvolatile state for grants and receipts. A temporary router filesystem
   cannot establish recovery across reboot.

## Handoff and rollback

Follow the [OpenWrt runbook](openwrt/README.md) for initial installation,
controlled upgrades and rollback. The internal two-binary bundle requires separate [LuCI files](openwrt/README.md#luci-management). The OpenWrt release archive includes them.

Use the [local test environment](../CONTRIBUTING.md#local-tests)
to rehearse a Rust service restart without devices or the Python SDK.

```sh
LABDOCK_BIN="$PWD/target/labdock-local-1/macos-arm64/labdock" \
  python -m unittest discover -s tests/interop -p 'test_restart*.py'
```

The history test checks a prior physical journal and local receipt without
opening hardware. The lifecycle test starts the same binary twice, drains it, checks refusal and
read-only job access, reuses the port, verifies the changed instance and
confirms an old receipt triggers no work. A version change and host
reboot still need independent evidence.

1. Authorize the window and identify the exact host. Record existing
   services, permissions, restricted address, device identities, supervisor
   state, storage, restore material and recovery contact. Preserve the
   previous executable and configuration, or document a clean installation.
2. Verify the new file and hidden dependencies before changing startup.
   Check the private durable journal, locks and disposable staging volume.
   Confirm available space and a rollback path that preserves consumed
   grants. Keep the optional UI out of the core startup dependency chain.
3. Follow the [drain procedure](openwrt/README.md#upgrade-and-restore)
   when replacing a running Rust instance. An unrelated owner must remain
   isolated. Never treat an empty dashboard as proof that the host is idle.
4. Verify one process under supervision, its digest, address, peer policy,
   expected devices, state, health and fresh instance. Verify an approved
   serial exchange and restart recovery separately. Stop on any mismatch.
5. To roll back, drain the candidate, restore the previous binary,
   configuration and supervisor settings, then verify ownership and health.
   For a clean first install restore the pre-install state without deleting
   any newly consumed grant markers or unresolved outcomes. Never restore
   an older journal over a newer one. Host rollback cannot undo device
   programming. Record the result
   before any separate decision on permanent use.

### Recover a packaging failure

If all four build jobs passed on the same attempt, run **Reassemble build
artifacts** on main with the original Actions run ID and exact `v` version.
This read-only workflow checks the build origin and version, checks out the
original tree, supplies the Linux build host platforms to older collectors,
and checks the candidate again. It never moves tags or publishes releases.
Compare the four executables with the original artifacts and verify the
source, notices and installer before attaching the candidate to a draft.
