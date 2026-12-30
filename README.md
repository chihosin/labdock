# ![LabDock](docs/public/logo-horizontal.svg)

LabDock provides a Rust CLI and server for UART, hardware debugging and
verified programming over Tailscale. Use the same binary for a headless
[OpenWrt service](packaging/openwrt/README.md), a Linux or macOS terminal
host, and development clients. Agents use the [project Skill](.agents/skills/labdock/SKILL.md).
Scripts use `--json`. Run `labdock --help` for commands.

## Install or upgrade

The [LabDock installer](https://labdock.chihosin.ink/) downloads the
[latest stable release](https://github.com/chihosin/labdock/releases/latest)
for your platform. You can also [build from source](#local-build-on-linux-or-macos).

```sh
curl -fsSL https://labdock.chihosin.ink/install.sh | sh
```

On **macOS and Linux**, run this as your own user. Put `~/.local/bin`
first on PATH. On **OpenWrt**, run as root with Tailscale connected.
The [OpenWrt installer](packaging/openwrt/README.md#install-or-upgrade-from-a-release)
starts the service and installs the LuCI page when available. For a
user-only install on OpenWrt, replace `sh` with `sh -s -- --user`.
Prebuilt downloads cover arm64 and x86_64.

```sh
labdock --version
labdock update --check
labdock update
```

New installs default to Stable. To try a development build, append
`-s -- --channel main` or `-s -- --channel nightly` after `sh`. Main follows
successful main builds. Nightly is built daily at 02:23 UTC+8. Switch with
`labdock update --channel main`, `--channel nightly` or `--channel stable`.
An explicit switch can downgrade. Plain `labdock update` follows the
installed channel and never downgrades. Use `labdock update --version 0.1.0`
to select a published tag, after checking state compatibility. A desktop
host keeps running its old executable until you restart it when idle.
The OpenWrt installer refuses to replace a busy owner. For automation,
checksums and recovery see the [release guide](packaging/README.md).

### Optional Agent Skill

```sh
labdock skill install
```

This copies the [Skill](.agents/skills/labdock/SKILL.md) from
the installed binary into `~/.agents/skills/labdock`. Repeat after
a CLI upgrade to refresh it. Local edits block replacement or removal.
The CLI installer leaves your agent configuration alone.

Run `labdock skill uninstall` to remove the Skill and `labdock uninstall`
to remove a managed executable or OpenWrt service. These actions are
independent. Stop desktop hosts first. Pairing, settings and task receipts
stay in place for reinstallation.

### Local build on Linux or macOS

From a trusted checkout, use Git, Python 3 and Rust 1.100.1. Run the commands
as your own user. The first command prepares the pinned probe-rs patches.
Repeat it after updating the checkout. See [offline builds](packaging/README.md).

```sh
python3 packaging/probes.py
cargo build --release --locked --features quic
sh install.sh
labdock --version
```

The [installer](install.sh) links `~/.local/bin/labdock` to the selected
release under `~/.local/share/labdock/current`. One executable
provides both the client and the server. Add `~/.local/bin` to PATH if
needed. For verified prebuilt packages, upgrades and rollback see
[installation](packaging/README.md#user-installation). The installer
leaves running services, shell files and pairing state alone.

## Operate a host

Use `labdock discover` to inspect local serial interfaces without opening them.
Run `labdock serve` to start a local automatic host with the terminal
dashboard. It listens on loopback by default. For remote access
bind to the host's Tailscale IPv4 and use a private, persistent state
directory. Run this in a terminal on the host.

```sh
labdock serve --bind "$HOST_IP:48200"
```

On each workstation run the following commands. Keep the first command
open and [approve the matching request](#remote-dashboard-management)
on the host. The first paired host becomes the default.

```sh
labdock pair "$HOST_IP"
labdock --json list
labdock dashboard
```

For a hardware-free preview run
`labdock serve --fixture-only --bind 127.0.0.1:0` in a terminal.

The terminal workspace
uses the same controls on macOS and Linux. At 76 columns and 19 rows or
larger, devices and serial traffic appear on the left. The selected
interface, recent tasks and event log stay visible on the right.
Smaller terminals display the focused panel. An arrow marks the current
row. The active panel has a green border in color terminals.

The device list shows a status symbol, alias (or USB name) and type. Select a row
to see its interface ID and USB route in the inspector. For example, `2-3.2.5` means bus 2, hubs
on ports 3 and 2, then device port 5. Expand a group with Space to see
separately available interfaces. The inspector lists physical functions
even when only the serial interface is available.

Task rows use ✓ for success, × for failure, ↑ for upload, ▶ for running
and ! for interruption. ↶ marks history. The focused task shows the
full ID and state in the footer. Log times are UTC when observed by
this terminal. Enter shows the date and time of the selected event.

| Screen | Controls |
| --- | --- |
| Publish (`--mode manual`) | Space or Enter toggles an interface. Ctrl+Enter or S starts the selection. Use S when the terminal sends plain Enter for both. R rescans. Esc clears the filter or cancels. |
| Devices | 1 or D focuses devices. / filters live. Space folds a USB group. Enter inspects an interface. M in Dashboard opens the serial monitor immediately. E edits labels and P pauses or enables the USB group when managing. |
| Tasks | 2 or T focuses tasks. Move to pin a task by ID. Enter opens its result. Esc returns, then Esc follows the latest task. Verification and boot are separate. |
| Event log | 3 or L focuses recent status changes. Enter opens the full event. Esc closes the inspector. Esc in the list jumps to the latest event. |
| Clients | 4 opens Clients on the host or a paired Dashboard. A approves a request. D rejects or revokes. Y confirms. Esc cancels. |
| Navigation | Switch panels with ←/→ or Shift+Tab/Tab. Move with ↑/↓ or J/K, Page Up/Down, Home/End. ? opens shortcut help. C requests endpoint copy via OSC 52. |
| Exit | Q detaches a viewer. On the owner Q or Ctrl+C begins drain. Press Q again when idle to stop. |

Use `COLORTERM=truecolor` or `COLORTERM=24bit` for RGB colors on a
compatible terminal. The fallback uses 256 colors. Set `NO_COLOR=1`
for monochrome output.

On the owner or an authorized dashboard, E opens alias and board fields. Tab switches fields,
Ctrl+U clears the active field, Enter saves both and Esc cancels. Edits
in the selector apply when starting the selected interfaces. Stable IDs
and hardware grants remain unchanged. The owner uses private
`aliases.json` under `--state-dir`. Without explicit state or a grant
directory, physical hosts with a TUI or required pairing use
`$XDG_STATE_HOME/labdock/host` or `~/.local/state/labdock/host`.

OpenWrt, Linux and macOS default to automatic USB serial publication.
Start with no devices or attach more while running. Linux and OpenWrt
use the kernel TTY driver. macOS maps each USB callout and dial-in pair
to one interface. Bluetooth, pseudo-terminals and built-in system consoles
are outside this inventory. Discovery, lists and dashboard refreshes
leave the ports closed. A remote serial request obtains the exclusive
lease before opening a port. A shared console releases it after the last participant and any concurrent JTAG owner detach.
Both automatic and manual hosts can load a private `--grants` file.
See [concurrent CDC and JTAG](engineering/protocol/physical.md#concurrent-cdc-and-jtag)
and [hardware flow control](engineering/protocol/physical.md#flow-control-and-loss).

Use `--no-tui` for unattended operation. To publish a fixed selection,
use `labdock serve --mode manual` in a terminal or supply `--select`,
`--config` or `--publish`. Only explicit board grants enable debugging
or programming. Read [ESP serial control](engineering/protocol/physical.md#esp-serial-control)
before connecting a monitor.
For OpenWrt see [LuCI management](packaging/openwrt/README.md#luci-management)
under Services → LabDock.

### Remote dashboard management

Run `labdock pair "$HOST_IP"` with the server's numeric Tailscale IPv4
and optional port (default 48200). Both computers advertise their system
hostname by default. The server name becomes the local profile name on
first pairing. Verify the address and code within 120 seconds.

| Choose a name | Command |
| --- | --- |
| Client label in LuCI, Clients and on the host | `labdock pair "$HOST_IP" --client-name "Bench Mac"` |
| Local profile for this server | `labdock pair "$HOST_IP" --name lab` |
| Server name advertised to all new clients | `labdock serve --bind "$HOST_IP" --server-name lab` |

Combine `--client-name` and `--name` as needed. The aliases `--device` and
`pair --profile` work too. Repeating pair with a new name keeps the
authenticated identity. A profile rename also updates the default selection.
Omitted names preserve an existing pairing. When two hosts share a name,
choose a unique `--name` for the new endpoint. Check `labdock hosts`
for the profile, server name and client label.

- **First computer** — on the host TUI press **4**, select the
  request, then **A** and **Y**. On OpenWrt open **Services → LabDock → 客户端**
  with LuCI write access. For headless recovery use
  [the private owner socket](packaging/openwrt/README.md#remote-terminal-management).
- **Additional clients** — approve on the same screens, on a paired Dashboard
  with **4**, or from the CLI on any paired computer.
  Match the request UUID and code before granting access.

```sh
labdock clients
labdock clients approve "$REQUEST_ID" --code "$CODE"
labdock clients revoke "$CLIENT_ID"
```

Use `labdock clients reject "$REQUEST_ID"` for an unwanted pending request.

Every paired computer can use published devices, edit labels, change
publication, restart LabDock and manage other clients. Only approve
trusted computers. Hardware grants and exclusive leases still apply.
Revoking a computer disconnects its sessions. Reconcile active work first.

To reconnect after revocation, run the same `labdock pair "$HOST_IP"`
command. A valid pairing is reused. If the host reports that the old ID
is unpaired, approve the new code. Only a successful approval replaces
the saved credential. A different host cannot take over a profile name.

`labdock hosts` lists local profiles. Use `labdock use lab` for a new default,
`labdock --profile lab dashboard` for a single command, or `--endpoint`
for an explicit address. `labdock unpair lab` forgets the local credential
only. Revoke the old entry on the host before re-pairing a moved workstation.
Each account keeps its own private `$XDG_STATE_HOME/labdock/hosts.json`
(default `~/.local/state/labdock/hosts.json`, mode 0600).
Keep private credentials out of logs and version control. The service
stores public keys and client identities in `clients.json` in its private state directory.
Remote connections always require approval. Use `--require-pairing` to
protect trusted loopback from the first connection too.

- **MANAGE** shows paused devices too. P then Y toggles access for the
  selected serial port and its associated probe. A paused group (Ⅱ)
  stays in the host OS but disappears from ordinary inventory. Reconnecting
  the same stable ID or restarting the service preserves the pause.
  An active lease on that group blocks the change.
- X then Y restarts only LabDock. Esc cancels. Active work, drain or
  pending receipts block restart. Wait for **Service restarted**, which
  requires a new instance ID. Q only detaches the dashboard.
- The header samples local `tailscale status --json` every six seconds
  when available. In `Tailscale v4 · direct v6`, v4 is the LabDock endpoint
  and v6 is the direct tunnel transport. DERP shows the relay region.
  An idle peer can show `path unknown`. Missing status leaves the path blank.

Paired CLI commands authenticate automatically. List and one-shot
dashboard requests return the published inventory.
See the [operator protocol](engineering/protocol/physical.md#dashboard-management).

### Shared serial console

Use a paired workstation and a host advertising `shared_console`. Choose
the exact published serial ID or a unique alias from `labdock list`.
This console connects to the board UART. It provides no OS shell on the
device host.

```sh
# Agent workstation, open if idle and leave input free
labdock serial "$SERIAL_ID" --monitor

# Second workstation, join only if the console already exists
labdock serial "$SERIAL_ID" --watch
```

In `labdock dashboard` select the serial row and press **M** to start
watching immediately. This opens an idle port or joins an existing
console using its current settings. Initial open and final close can
affect modem lines and reset some boards. Use **Enter** to inspect
the interface without opening it.

On a terminal the header shows the device and line settings. The two
bottom rows stay visible while the device scrolls or clears its screen.
Check **Writer** for the current holder. **Watching** is read-only,
**Requesting** waits for handoff and **Interactive** sends input to
the device. When you have input, press Enter to redraw a silent shell
prompt. The [Zephyr shell fixture](tools/lab/s3-shell/README.md)
provides sample commands. Set `NO_COLOR=1` for monochrome output.

While watching in the full-screen console, press **W** to take or
request input, **H** for history or **Q** to go back. Press **W**
again during a pending request to cancel it. In **Interactive** mode
these letters go to the device. The prefixed shortcuts work in both modes.

| In the console | Result |
| --- | --- |
| Ctrl+T then W | Take free input, request it from the current writer, cancel your pending request or release your own input |
| Ctrl+T then Y or N | Accept or deny the pending request as the current writer |
| Ctrl+T then H | Open recent device output while live reception continues |
| K / J in history | Page up / down |
| Space or Q in history | Return to live output |
| Ctrl+C | Send an interrupt byte to the device when writing |
| Ctrl+] | Detach and return to the shell or Dashboard |

To catch up before watching, run `labdock serial "$SERIAL_ID" --watch --replay`.
The host keeps up to 16 KiB of received bytes in memory for the lifetime
of the shared console. The last participant leaving clears this history.
No previous output is sent by default. An explicit replay can include
sensitive device echoes. JSON clients receive a separate Base64 `history`
event. A replay never feeds input to the board or the live capture file.

In [LuCI](packaging/openwrt/README.md#luci-management) choose **设备 → 控制台**.
Join as an observer or confirm a new open, then use **申请输入** for
line input and **回放 16 KiB** for the current session's recent output.

A request expires after 30 seconds. Releasing input makes it free.
Only acceptance passes it directly to the requester. A dropped writer
leaves input free for an explicit claim. Check the current prompt before
typing. The board can still be processing an earlier command.

Plain `labdock serial "$SERIAL_ID"` at a terminal starts as the writer
or joins a shared console with free input. When another computer owns
input use `--watch` instead. Participants see new device output including
anything the device echoes. Watch the observer count before typing secrets.
Use `--json` for structured participant changes. Redirection alone cannot
take input in `--monitor` or `--watch` modes.

**USB reconnect.** If the host reports device loss, Dashboard and the
shared CLI wait up to 15 seconds for the same strongly identified
interface on the same service instance. A reset and a brief unplug
can look identical. The TTY number may change. The terminal shows
the countdown and ignores input except for cancellation (Ctrl+]).
When it reconnects, check the new prompt and use Ctrl+T then W to
request input again. Boot output during the gap can be lost.

An idle port opened with Dashboard M, `--monitor` or a normal interactive
open can start a new console. An existing session joined with Dashboard M
or `--watch` waits for someone else to reopen it. A transfer to another
device, a new host instance or an attachment-only identity requires
manual selection. To avoid reset loops, the client stops after three
reconnect attempts across consecutive sessions shorter than 15 seconds.

Serial bridges, `--command`, timed exclusive reads, `--follow`, reset on
open, explicit modem settings, hardware flow control and 1200 baud
remain separate. End the shared session before using an exclusive
operation. See [protocol and limits](engineering/protocol/physical.md#shared-serial-console).

### ESP32 serial monitor and reset

Choose the exact USB interface from `labdock --endpoint "$ADDR" list`.
Verify the board and its reset wiring first. Run one command at a time.

```sh
labdock --endpoint "$ADDR" serial "$SERIAL_ID" --reset
labdock --endpoint "$ADDR" serial "$SERIAL_ID" --action bootloader
labdock --endpoint "$ADDR" serial "$SERIAL_ID" --action reset
labdock --endpoint "$ADDR" serial "$SERIAL_ID" --no-dtr --no-rts --duration 1
labdock --endpoint "$ADDR" bridge serial "$SERIAL_ID" --rfc2217
```

Omit `--reset` for ordinary monitoring. Ctrl+T then R resets, P enters
download mode, D/d asserts/releases DTR and S/s asserts/releases RTS.
Ctrl+] exits. The standalone actions only drive lines. Verify the target
response before proceeding. Use the printed RFC 2217 URL with a compatible
tool that needs line control. A PTY only forwards data.

For example, keep the bridge running and substitute its printed URL below.
IDF Monitor normally resets the board on connection. Add `--no-reset` to
skip that request. Opening a port may still change the physical lines.

```sh
python -m esp_idf_monitor --port "$URL" --baud 115200 --target esp32c3 -d
```

## Hardware coverage

Prefer `labdock flash` for supported firmware. After accepting the upload,
the device host programs and verifies the board even if the client disconnects.
Track the task in Dashboard, the host TUI or LuCI and use `labdock job` to
check the result. See the [programming workflow](.agents/skills/labdock/SKILL.md#choose-one-authorized-operation).

Use `bridge serial` for compatibility with external tools. A bridge exposes
a serial session and creates no flash task. LabDock never switches to a
bridge automatically after a failure.

Official builds include [QUIC serial bridges](engineering/protocol/serial-quic-v1.md).
For a source build with the same support, use
`cargo build --locked --release --features quic`.
The host switch defaults to off. A headless owner can add `--serial-quic`
to `serve --no-tui --state-dir DIR`. Use the [LuCI switch](packaging/openwrt/README.md#optional-quic)
on a managed host. Check the UDP grant on the same port as TCP first.
Pairing and discovery still require TCP. Append `--transport tcp` to
skip UDP or `--transport quic` to require QUIC for a new bridge.

Check the [physical protocol](engineering/protocol/physical.md) for the
grant format, supported targets, write limits and recovery rules. USB
discovery alone never authorizes programming or debug.

| Hardware | What to expect |
| --- | --- |
| USB serial adapters | Shared console and exclusive bridges. The host needs a working OS driver and a serial device node. Verify electrical line behavior on your adapter. |
| ESP32-C3 and C6 | Native USB Serial/JTAG, RISC-V debugging, GDB, ROM operations and guarded writes. Confirm the actual chip before any reset or write. |
| ESP32-S3 | Coordinated dual-core control, GDB and ROM programming. Check both cores and application liveness after debug. |
| R2 with nRF54L15 | Bulk CMSIS-DAP, native and GDB sessions. The tested probe lacks nRESET. Radio deadlines can expire during long halts. Check the application after release. |

If a client disconnects during a write, query the original task with its
receipt. Never replay an uncertain submission. See the
[recovery procedure](.agents/skills/labdock/SKILL.md#recover-without-replay).

## Try the synthetic service

Use Rust 1.100.1 with Cargo. Run the service in one terminal.

```sh
python3 packaging/probes.py
cargo build --locked
target/debug/labdock serve --fixture-only --bind 127.0.0.1:0 --no-tui
```

Copy the numeric loopback endpoint from the ready event into the next
terminal. Use the same file for the client.

```sh
export ADDR=127.0.0.1:REPLACE
target/debug/labdock --endpoint "$ADDR" --json list
target/debug/labdock --endpoint "$ADDR" --json serial serial-00 --command ping --duration 1
```

Stop the service with Ctrl-C. The [fixture protocol](engineering/protocol/fixture.md)
covers synthetic serial, debug and upload operations. The client can also
connect to an existing v1 service. Do not point diagnostic commands at a
live endpoint. The fixture service has no physical adapter or production listener.

## Project documentation

- [Bilingual website and interactive demo](docs/README.md)
- [Architecture](engineering/architecture.md) and [wire protocol](engineering/protocol/physical.md)
- [Installation and rollback](packaging/README.md) and [OpenWrt management](packaging/openwrt/README.md)
- [Contributing and testing](CONTRIBUTING.md), [reporting issues privately](SECURITY.md) and [changes](CHANGELOG.md)

## License

Copyright © 2026 Chiho Sin. All original LabDock code, documentation, tests,
configuration and artwork are distributed under the
[GNU GPL version 3 or any later version](LICENSE), without warranty.
Each release includes third-party notices and a corresponding source
archive with the original dependency sources. Third-party code retains
its own notices and license terms. Website components and fonts with their
own licenses are listed in [the website notices](docs/NOTICE.txt).
