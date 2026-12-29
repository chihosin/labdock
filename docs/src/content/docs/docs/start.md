---
title: Install LabDock and try it locally
description: Run the installer on macOS or Linux, then start a simulated host and check a serial reply in two terminals.
---

Test the client and host on one computer without a board or a Tailscale connection. If both terminals already recognize `labdock --version`, [start the simulated host](#fixture). For a router, use the [OpenWrt guide](../openwrt/#prepare).

## Install on macOS or Linux {#channels}

The installer fetches the [latest stable release on GitHub](https://github.com/chihosin/labdock/releases). Run this command as a regular user.

```sh
curl -fsSL https://labdock.chihosin.ink/install.sh | sh
```

The script detects the operating system and CPU (arm64 or x86_64), verifies the downloads and links `~/.local/bin/labdock` to `~/.local/share/labdock/current/labdock`. If you see `no stable release available`, check whether a stable release is public.

## Check the installation {#install}

Open two terminals and run these commands in each. The installer leaves your shell configuration unchanged. The `export` only affects the current shell.

```sh
export PATH="$HOME/.local/bin:$PATH"
labdock --version
```

## Terminal 1 · Start the host {#fixture}

```sh
labdock serve --fixture-only --bind 127.0.0.1:0 --no-tui
```

Leave the process running. In the `ready` event, check that `fixture_only` is `true` and copy the `endpoint`. Port `0` asks the OS to choose a free port. The number changes each time.

## Terminal 2 · Send ping {#ping}

Replace `REPLACE` with the port number you just saw. Look for `fixture_only: true` and `serial-00` in the inventory. Stop if either is missing.

```sh
export ADDR=127.0.0.1:REPLACE
labdock --endpoint "$ADDR" --json list
```

```sh
labdock --endpoint "$ADDR" --json serial serial-00 --command ping --duration 1
```

Look for these events in the output.

```jsonl
{"event":"state","settings":{"baudrate":115200},"state":"connected","v":1}
{"event":"ack","id":"command","v":1}
{"data":"cGluZwo=","event":"data","v":1}
```

The host acknowledges the write with `ack`. The `data` event carries the echo. Its Base64 value `cGluZwo=` decodes to `ping` plus one LF byte. LabDock adds that byte to `--command`. A real board needs its own [reply check](../exchange/#reply).

Press **Ctrl+C** in terminal 1 to stop the host.

## Update or remove LabDock {#update}

Run `labdock update --check` to check for updates, then `labdock update` to apply one. Updates follow the installed channel by default. Main and Nightly require their own published builds and channel indexes. Restart a running desktop host when idle to load the new binary.

Use `labdock uninstall` to remove the managed CLI. Pairing state and receipts are preserved. The [Agent Skill](../agent/#install) is installed and removed separately.

## Optional source build {#build}

To modify or verify the code locally, use Git, Python 3.11 or later, and Rust 1.100.1 with Cargo.

```sh
git clone https://github.com/chihosin/labdock.git
cd labdock
python3 packaging/probes.py
cargo build --release --locked
sh install.sh
```

The repository’s `install.sh` installs the local `target/release/labdock`. After updating the checkout, repeat the patch, build and install steps, then [check the version](#install).
