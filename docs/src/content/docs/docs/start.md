---
title: Try LabDock without hardware
description: Build the CLI on Linux or macOS and send ping through a simulated serial port on loopback.
---

Open two terminals on the same computer. One runs a simulated device host. The other sends `ping` and checks the bytes that come back. You can leave Tailscale disconnected.

## Install a prebuilt release {#channels}

On macOS and Linux, use the installer as a regular user. The first command requires a published Stable release. If none is available, select Main below or [build from source](#build).

```sh
curl -fsSL https://labdock.chihosin.ink/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
labdock --version
```

If you want a development build, choose a published Main build with the following command. Main follows verified builds of the main branch. Nightly is scheduled daily at 02:23 UTC+8.

```sh
curl -fsSL https://labdock.chihosin.ink/install.sh | sh -s -- --channel main
```

Put `~/.local/bin` first on `PATH` in both terminals. Check `labdock --version`, then [start the host](#fixture). For later updates, `labdock update` follows the installed channel. Preview a switch with `labdock update --channel nightly --check`. Only run `labdock update --channel nightly` or `labdock update --channel stable` when you intend to switch. An explicit switch can install an older version.

## Build on Linux or macOS {#build}

If `labdock --version` already works in both terminals, [start the host](#fixture). Otherwise, install Git, Python 3 and Rust 1.100.1 with Cargo. Run these commands as your regular user.

```sh
git clone https://github.com/chihosin/labdock.git
cd labdock
python3 packaging/probes.py
cargo build --release --locked
```

For a temporary trial, open the repository root in **both terminals** and run the next block in each. The change to `PATH` lasts for this shell only.

```sh
export PATH="$PWD/target/release:$PATH"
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

## Keep the CLI {#install}

To keep this build, run the installer from the repository root. It links `~/.local/bin/labdock` to the managed version. Put that directory first on your shell's search path.

```sh
sh install.sh
export PATH="$HOME/.local/bin:$PATH"
labdock --version
```

After updating the checkout, rerun `python3 packaging/probes.py` before rebuilding. For prebuilt packages, match the installer to a [published release](https://github.com/chihosin/labdock/releases). Check the [installation guide](https://github.com/chihosin/labdock/blob/main/packaging/README.md) for offline builds and rollback.

Next, [pair with a physical host](../host/) or [watch the browser demo](../../demo/).
