# OpenWrt device host

Use the [host procedure](../../CONTRIBUTING.md#hardware-tests)
for notice, authorization and owner checks. Use an existing Tailscale
installation. Approve each client separately after installation.
The init script uses `--mode auto`. Every USB serial interface with a
kernel driver and TTY node is published to paired clients by default. No
per-model or per-ID setup is required. The service can start without
devices. Discovery, LuCI polling and remote listings leave TTYs closed.
Only a serial request that obtains the exclusive lease can open a port.
A shared JTAG session can keep an existing TTY open through detach.
The launcher reads `/etc/labdock/state/grants.json` when present.
Use an owner-only regular file in the private state directory. Changes
take effect on an explicit drained restart. Automatic discovery never
creates a grant. Keep requests, pending markers and receipts when
removing a spent grant. See [physical protocol](../../engineering/protocol/physical.md#guarded-debug).

For a missing adapter, check `lsusb`, the bound interface driver and
`/sys/class/tty` first. Compare `labdock discover` with the LuCI device
table and a remote listing. A USB device without a kernel serial driver
needs the corresponding driver before the service can publish a port.
The LuCI view refreshes every five seconds.

## Install or upgrade from a release

For arm64 or x86_64, use a root shell with procd, curl, CA certificates,
sha256sum, tar, cmp, ip, jsonfilter and an active Tailscale IPv4 on
`tailscale0`. Allow room in /tmp for the archive and extracted files and
persistent space for the new executable and an upgrade backup. To install
the latest stable release, run the following command on the router.

```sh
curl -fsSL https://labdock.chihosin.ink/install.sh | sh -s -- --openwrt
```

On a fresh host the script uses the interface address on port 48200.
To select a listener, set `HOST_IP` to the host's Tailscale IPv4 and
use `sh -s -- --bind "${HOST_IP}:48200"` as the pipe destination.
The installer starts and enables the procd service,
links `/usr/bin/labdock` when free, and installs the four management files
and reloads rpcd if LuCI is present. Sign in to LuCI again if needed.
Use `sh -s -- --user` as the pipe destination for a user-only executable.

Run the same command or `labdock update` as root for an upgrade.
Use `labdock update --check` to preview it. The [setup script](setup.sh) preserves
the listener, host name, state, credentials and boot enablement. A running
owner with local administration is required. Identical files skip restart.
An active lease, task or pending receipt blocks replacement. Once idle,
the installer verifies its backup before draining, rechecks the owner,
stops it, switches the files and verifies a different running instance.
If startup fails, automatic recovery requires a successful stop. The installer
checks the backup and restored files against the original digests before
restarting the previous version. A failed stop or verification requires
manual recovery. Check service ownership before touching installed files.

Each new `/usr/lib/labdock/rollback.*` directory contains the previous
program files and `SHA256SUMS`. Run `sha256sum -c SHA256SUMS` inside the
selected directory before manual restoration. Compare against a trusted
release or independent copy if integrity is uncertain. Retain a separate
copy of durable state before changing formats. See the
[release guide](../README.md#github-releases) for version pinning.

If a new operation wins the race to start, the service rejects the
installer's idle-only drain. Wait for the operation to finish before
retrying. A retry can finish a drain recorded by the installer for the
same instance and revision. A manual drain stays under operator control.
After a successful upgrade, the installer keeps the latest rollback and
prunes older verified copies with the same component list. Inspect changed
or incomplete backups manually.

## Remove and reinstall

Run `labdock uninstall` as root while the owner is online and idle.
The command checks installed files against the receipt, drains the
owner, stops and disables procd startup, removes the managed files
and reloads rpcd when needed. Changed files block removal.
It preserves `/etc/labdock` and rollback copies. Run the release
installer again to reuse the saved address and pairing. Confirm the
listener, startup links and paired clients afterwards. If the installation
is incomplete, inspect the service, receipt and backups before recovery.

## Manual first install

1. Verify the approved SSH identity, architecture, firmware and local
   tailnet address. Check free space, the private persistent volume,
   tmpfs capacity, other device owners and endpoint availability.
2. Prepare a private staging directory. Copy the verified Linux
   binary for the host CPU as `labdock`, [install.sh](install.sh) and
   [labdock.init](labdock.init). Supply the host's Tailscale
   IPv4 and port in the newline-terminated `address` file. Check fresh
   `labdock discover` output against the expected physical inventory.
3. Produce SHA256SUMS on the workstation over the four files, transfer
   over the verified channel and verify it independently on the router.
   Run `sh install.sh` from that directory. Existing installs are refused.
4. Run `/etc/init.d/labdock start`. [Pair the first client](#remote-terminal-management)
   before disconnecting SSH. Check
   `labdock --endpoint "$ENDPOINT" --json dashboard --once` from the
   authorized workstation. Compare instance, interfaces, identities,
   admission state and capabilities. Inspect the actual PID and listening
   address. This firmware's init status can say running during a crash loop.
5. Exercise drain and recovery only on an idle authorized test instance.
   Enable startup with `/etc/init.d/labdock enable` after success.
   Verify the start and stop links. Remove only your own temporary files.
   A reboot requires an approved window and independent recovery access.

The server advertises the router hostname by default. To override it,
put one name on a single line in `/etc/labdock/server-name` and
restart the drained service through procd. Existing workstation profiles
keep their names. Use `labdock pair "$HOST_IP" --name lab` to rename one.

The init script runs the foreground binary from /usr/lib/labdock.
It retains configuration and locked state under /etc/labdock.
The private /tmp/labdock-stage scratch path is disposable. The
16 MiB admission ceiling limits future approved uploads on this host.
The default service has uploads disabled. No firmware bytes go to the
overlay. Respawn is bounded to avoid indefinite rapid failures. Check
logread, free storage, independent service health and active owners after
any failure. An explicit stop must stay stopped.

## Upgrade and restore

When upgrading from shared-key management, retain the old init script,
ACL, view and peer file for rollback. Deploy the new executable, init,
ACL and view together. Reload rpcd and pair the first computer locally.
When upgrading a fixed-selection installation, save the old init script,
LuCI view and `publish` file for rollback. The new init script ignores
`publish`. Install the matching script and view with the candidate and
restore both when rolling back. Keep the same private state directory.

Drain the exact service PID with SIGUSR1. Confirm `draining`, zero live
operations, terminal receipts and no unresolved reservations. Stop via
the init script. Verify the old and new hashes out of band and use
[the switch helper](switch.sh) on the stopped service.

```sh
sh switch.sh "$OLD_SHA" ./candidate "$NEW_SHA"
/etc/init.d/labdock start
```

Recheck the listener, configuration, receipt state, new instance, paired
clients and startup links. For rollback drain and stop the new owner
first. If startup failed, stop the supervisor and confirm the PID is absent.

```sh
sh switch.sh "$NEW_SHA" "/usr/lib/labdock/labdock-$OLD_SHA" "$OLD_SHA"
/etc/init.d/labdock start
```

The helper retains the replaced executable by digest. Review free space
before upgrades. Keep a verified recovery version. Preserve private state
and never downgrade through an incompatible journal schema. To reverse
an initial installation, stop and disable this service only and archive
its records before removing owned files.

## Remote terminal management

Follow [client pairing](../../README.md#remote-dashboard-management).
With write access, open **客户端** in LuCI to approve, reject or
revoke. All paired computers have the same access. Check the request code, device name and source IP.
For initial setup without LuCI or recovery without a paired computer,
run these commands as the owner over verified SSH while the client waits.

```sh
sock=/tmp/labdock-stage/admin.sock
/usr/lib/labdock/labdock clients --socket "$sock"
/usr/lib/labdock/labdock clients --socket "$sock" approve "$REQUEST_ID" --code "$CODE"
```

A headless Linux or macOS host with paired access uses `$STATE/admin.sock`
by default. The owner TUI handles approval directly in interactive mode.
The durable registry is `$STATE/clients.json`. Preserve it on upgrade.
A dashboard restart re-executes LabDock under its existing supervisor.
It does not reload procd arguments, the router or its network services.

## LuCI management

Open **Services → LabDock** in the existing LuCI instance. The
route is `/cgi-bin/luci/admin/services/labdock`. Reauthenticate
after an ACL reload. The page uses the existing LuCI RPC transport.
The daemon needs neither a browser nor a separate web server.

1. Confirm a matching binary and init script. The script enables
   `--local-admin` on the owner's private staging directory. Only the
   owner binds `admin.sock` (0600). Save the prior script outside init.d.
2. Verify hashes and check for collisions. Copy **only the four files**
   from [luci/root](luci/root) to their matching absolute paths. Set the
   RPC executable to 0755 and the menu, ACL and JS to 0644. Use root
   ownership. Keep existing directory permissions. Reload with
   `/etc/init.d/rpcd reload` in an authorized window. Verify with
   `ubus -v list labdock` and `ubus call labdock status '{}'`.
3. Grant the `luci-app-labdock` group to intended users only.
   Read permits status. Management needs read and write. Write permissions cover
   alias, publish, drain, stop, start, clients, client, serial_transport and console. Client lists
   include pending codes and require write access. No method accepts
   device paths, service names, host shell commands or firmware images. Keep status
   snapshots private as they identify interfaces and the listener.
4. Device checkboxes pause or resume complete groups. A new group
   starts published. If the device set changes, refresh the selection
   before saving. Preview includes hidden search results. Changes
   take effect immediately when idle. Alias changes and paused groups
   survive restart in `state/aliases.json` and `state/paused.json`.
   External updates or stale revisions can prevent a save. Recheck the
   current instance before trying again. A missing socket can also mean
   that the service is waiting for its network.
5. Drain closes admission. Stop requires a drained, idle service with no
   pending reservation. Start uses the saved supervisor configuration.
   Closing the tab leaves the service running. Log entries are the last
   40 successful management events of this instance. Use the original
   receipts to investigate task outcomes.

6. Open **设备 → 控制台** to watch a published shared session. For an
   idle device select the baud rate and explicitly choose **打开并监听**.
   Opening can affect modem lines. Choose **申请输入** to claim a free
   writer or request a handoff. Only the writer can send a line, select
   its terminator (including none), send Ctrl+C, or grant a request.
   **回放 16 KiB** renders a separate, read-only snapshot of current
   device output. **清屏** only clears the local live display.
   **断开并关闭** releases this attachment. A browser that stops polling
   loses the attachment after 12 seconds. Keep the tab active.
   Use the CLI for byte-oriented programs and high-rate output.

The local `console` method uses the private owner socket and the same
session loop as CLI clients. A status binding pins a published interface
without exposing its raw identity. Each attachment gets a private token
and ordered request number, both scoped to the service. Polls drain up to
48 KiB of live output. Overflow closes the attachment. Input is limited
to 1024 UTF-8 bytes per submission including the terminator. Only the
serial ACK confirms delivery to the UART. After an uncertain result,
inspect the device before sending anything else. The browser never
retries a command automatically.

To remove the UI, remove only its four verified files and reload rpcd.
A rollback to a build predating local administration must also restore
the earlier init script before starting it. Check the effective allowlist
first. An older binary may ignore paused groups. Keep such groups out of
the supervisor's allowlist before any downgrade. Preserve durable state.

## Optional QUIC

Official packages include QUIC. It starts disabled on a new host.
For custom builds, enable the `quic` feature on both ends.
In **概览** under **远程串口桥接**,
choose **启用 QUIC** while the owner is idle. Verify the UDP port and active
TCP and QUIC counts. Give only approved clients access to UDP on the TCP
port. A TCP grant alone leaves UDP blocked. LabDock changes no network rules.

Only the local owner can change `serial_transport`. The write requires
the current revision, no drain, no busy interfaces, and no pending receipts.
The owner stores `state/serial-quic.json` privately. A missing file means
off. The switch takes effect without restarting procd. A bind failure
during startup leaves TCP available once the tunnel exists. Check the
tunnel and port, then use **重试 UDP 监听** if needed.

Before rollback, choose **关闭 QUIC** and verify **未监听**. A TCP-only
binary ignores the setting. A later capable build can read it again.
Headless owners using `--serial-quic` should remove the flag first.
Do not combine the headless flag with managed state or `--local-admin`.
