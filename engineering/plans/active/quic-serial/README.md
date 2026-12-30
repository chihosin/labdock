# Optional QUIC for remote serial bridges

A host operator can enable QUIC in LuCI. A paired client can then use
one reliable QUIC stream for a new PTY, loopback TCP or RFC 2217 bridge.
Pairing and discovery stay on TCP. Choose the transport before requesting
a serial lease. See the [design and evidence](design.md).

**Status** · Research complete. Implementation, live device qualification
and deployment have not started. The next step is Q1. The IDs below are
proposed changes in landing order. No pull request exists yet.

| Change | Depends on | Primary files | Review before merge |
| --- | --- | --- | --- |
| Q1 · Protocol and baseline | Current main | `engineering/protocol/`, `tests/vectors/`, `tests/interop/`, `tools/lab/latency/` | Protocol and trust |
| Q2 · Shared admission and lifetime | Q1 | `src/service.rs`, `src/hardware/live.rs`, `src/management.rs`, `src/bridge.rs`, `src/bridge/rfc2217.rs`, `src/serial/trace*` | TCP parity |
| Q3 · Opt-in server | Q2 | `Cargo.toml`, `Cargo.lock`, `src/host.rs`, `src/network*`, `src/service*`, `src/management*`, `packaging/` | Security and host behavior |
| Q4 · Bridge selection | Q3 | `src/bridge*`, `src/network*`, `src/management/client.rs`, `src/serial/trace*`, `tools/lab/latency/` | Client interaction |
| Q5 · OpenWrt control | Q3 | `src/service/admin.rs`, `src/service.rs`, `packaging/openwrt/`, `tools/lab/luci-*.cjs` | LuCI interaction |
| Q6 · Distribution and qualification | Q4 and Q5 | `.github/workflows/release.yml`, `packaging/`, `docs/`, `README.md`, `CHANGELOG.md`, `engineering/` | Release readiness |

Q4 and Q5 can branch independently after Q3. Each change includes its
focused tests and documentation. Run builds and heavy tests serially.
Request operator review for the host, CLI and LuCI interactions before
merging. Release, deployment and hardware use require separate decisions.

## Scope and evaluation rules

Keep the [existing observability work](../../completed/serial-observability/README.md)
and the [agent workflow plan](../agent-workflows/README.md) independent.
Leave the shared console, interactive monitor, `--follow`, agent steps,
dashboard, debug, uploads and jobs on TCP. In particular, preserve the
single-connection `list.then=serial` optimization and cloned TCP cleanup
handle in `src/console/steps.rs`. Keep SDK logic and timeouts unchanged.
No changes to historical receipts or to the contents of the serial stream.

For each change record the source revision, local changes, binary hashes,
build options, platform, commands, counts, failures and unverified items.
Use the same machine and load. Measure main first, then alternate order
across five rounds. Compare the integrated build with QUIC disabled, TCP
forced and QUIC forced. Keep raw evidence private. Record sanitized
summaries under this plan. Treat the budgets below as proposed review
thresholds, not prior measurements or hardware guarantees. Investigate
a miss before proceeding. Never drop a failure or loosen a deadline.

## Q1. Freeze the contract and measure TCP

- [ ] Record the offer, ALPN, channel-bound proof, error classes and state
  transitions in a versioned proposal. Define a single irreversible
  transition before the first serial request write. Specify how a
  listener change invalidates an offer.
- [ ] Add synthetic protocol vectors and a failure matrix. Cover legacy
  peers, silent UDP, delayed handshakes, partial sends, lost ready, lost
  ACK and cancellation. Count serial opens at the server.
- [ ] Drive the current CLI against a paired synthetic service with PTY,
  raw TCP and RFC 2217 clients. Record stdout, ACK order, control behavior,
  disconnect cleanup and whether a lease exists at each failure point.
- [ ] Recreate the isolated impairment experiment under `tools/lab/`.
  Keep the test driver outside the shipped binary. Hold PTYs through
  child exit. Record cold process start, inventory, handshake, ready,
  first reply, complete reply and maximum gap separately. A missing
  result, unaccounted session or mismatched byte fails the baseline.

## Q2. Separate serial I/O from TCP ownership

- [ ] Extract only direct serial admission from the TCP dispatcher.
  Reuse the fixture and physical checks, `serial_session`, `serial::forward`
  and `wire`. Keep debug and job framing on their existing paths.
- [ ] Accept asynchronous stream halves in the bridge and RFC 2217 loops.
  Pass transport-specific cancellation and optional telemetry separately.
  Preserve descriptor-based TCP revocation and bounded diagnostics.
- [ ] Test partial writes, backpressure, concurrent reads, ACK IDs, purge,
  settings changes, pause, device generation, exclusive access, drain,
  storage loss and revocation. Prove one client cannot close another.
- [ ] Run the Q1 CLI cases and the existing interop tests on TCP. Require
  identical default output, lease counts and outcomes. Flag clean
  complete-reply p95 above baseline by more than 2 ms or sustained
  throughput below 95% of baseline. No new QUIC dependency in this step.

## Q3. Add a paired, serial-only QUIC listener

- [ ] Add an optional `quic` Cargo feature using Quinn, Tokio and rustls.
  Audit locked dependencies, certificate generation, license notices,
  supported platforms and static linking. Keep the feature off in the
  default build during development. Add a runtime opt-in for headless use.
- [ ] Implement interface binding, paired inventory offers, TLS identity,
  client proof and per-connection revocation as specified in the design.
  Require one serial stream. Reject other operations before dispatch.
  Enforce the existing 16 stream permits across both transports.
  Bound incomplete handshakes separately and reserve TCP query capacity.
- [ ] Test certificate mismatch, expiry, TLS channel mismatch, wrong IP,
  malformed frames, revoked IDs, listener replacement, UDP port conflict,
  drain races, second streams and 0-RTT rejection. Check that disabled
  builds never bind UDP or generate certificates.
- [ ] Drive a paired test client through a real isolated UDP socket to the
  synthetic service. Revoke one client during traffic. Only its connection
  and lease should close. Prove a lost TCP inventory socket after discovery
  does not end the QUIC session.
- [ ] Compare TCP-only and dual builds with UDP disabled. Require zero
  extra listening sockets and zero QUIC background tasks when off.
  Under 16 active sessions the seventeenth must fail admission while
  short inventory queries remain possible. Record peak RSS and open FDs.

## Q4. Select one channel before opening the bridge

- [ ] Implement the [client policy table](design.md#operator-experience)
  for all three local bridge types. Keep the current output timing,
  including RFC 2217 local accept before remote open. A late handshake
  cannot claim a port after TCP wins.
- [ ] Extend [serial diagnostics](../../../protocol/serial-timing.md)
  with requested and chosen transport, fallback reason, setup timings
  and bounded Quinn RTT and loss statistics. Separate local adapter type
  from remote transport. Report unavailable counters explicitly.
  Retain the per-open trace ID across both endpoints of the selected
  connection. Never join separate opens by controller or local generation.
  Keep older reports readable. Exclude credentials and payloads.
- [ ] Test every client and server version combination. Assert at most
  one serial request per invocation, including partial open, lost ready,
  lost ACK, reset and teardown. Require zero opens after failed trust
  checks and no TCP fallback in forced QUIC mode.
- [ ] Exercise the actual CLI, local PTY, raw TCP and RFC 2217 clients.
  Verify bytes, control ordering and `delivery_unknown` on both channels.
  Exercise old servers and UDP blocked in an isolated namespace.
- [ ] Measure cold ready separately. Start with a 500 ms probe budget.
  Flag blocked-UDP auto p95 above TCP by more than 600 ms. Require no
  UDP attempt for an older host. Run the weak-link matrix below.

## Q5. Expose the switch in LuCI

- [ ] Add status, revision-checked local mutation, rpcd ACL and LuCI view.
  Follow the [owner lifecycle](design.md#openwrt-lifecycle). Keep the
  current procd reload policy. Check the persisted setting on startup.
- [ ] Test read-only users, stale revisions, remote dashboard denial,
  active leases, pending receipts, storage failure, port conflict, boot
  without a tunnel and recovery on a new interface index.
- [ ] Use the packaged view with the controlled LuCI browser tests.
  Toggle on, refresh, start a bridge and verify its transport. A busy
  toggle must leave the session intact. Once idle, toggle off, refresh
  and verify TCP-only operation with no UDP listener. Test a service
  restart and a rollback in a disposable environment.
- [ ] Compare status request counts and latency against the Q1 host.
  Keep the existing five-second poll and zero additional periodic calls.
  A toggle must complete or report a bounded error inside the owner
  adapter's three-second timeout. No implicit procd restarts.

## Q6. Qualify the distribution

- [ ] Exercise builds with and without the feature. Keep one official
  executable per platform. Enable the feature in official builds only
  after review. Keep the runtime switch off by default. Verify locked
  sources, notices, offline packaging, installation and rollback.
- [ ] Follow [CONTRIBUTING.md](../../../../CONTRIBUTING.md). Run formatting,
  locked builds, workspace and example tests, Clippy, packaging, lab and
  complete interop suites serially. Repeat the relevant checks with
  `--features quic`. Include `test_admin`, `test_bridge_ready`, `test_controls`,
  `test_latency`, `test_loss`, `test_shared`, `test_stream` and new transport
  cases. Record skips. Keep Linux CI and macOS cross-build evidence separate
  from native runs.
- [ ] Test an old client with the new host and the reverse using actual
  binaries. Verify retained pairing, unchanged receipts and unchanged
  default output after upgrade and rollback. Document UDP policy, failure
  reasons and how to return to TCP.
- [ ] Record stripped and compressed ARM64 musl sizes, peak staging space,
  rollback space, idle and active process CPU, PSS, anonymous memory,
  RSS and file descriptors at 1, 4 and 16 sessions. Flag more than 2 MiB
  added to the stripped binary, 1.5 MiB extra single-session server PSS
  or 3 times TCP CPU per useful byte at equal paced load.
- [ ] Keep router qualification pending until the operator authorizes
  exact hosts, devices, actions, time window and recovery. Verify strong
  identities, free space, idle ownership and network policy first.
  Compare matching firmware and unmodified clients on each approved path.
  Report all failures, route, resource headroom, deadlines and cleanup.
  Restore the prior service and verify no residual leases. Deployment
  and default changes remain separate decisions.

## Weak-link acceptance

Use two PTYs and isolated packet impairment with real Rust endpoints.
Repeat clean, single key, jitter of up to 3 ms, random loss at 1%, 3%
and 5%, targeted request and tail loss, and bidirectional interruptions
of 50, 100, 250 and 500 ms. Also cover reordering, 1280-byte tunnel MTU,
UDP denial, idle expiry and tunnel replacement. Keep the previous 7 ms
one-way base delay. Schedule a 26-byte reply and another 128 bytes 9 ms
later after a 64-byte request. Test sustained 8-byte and 64-byte writes
at 11,520 useful bytes per second.

Use at least the prior per-protocol sample counts over five rounds.
Collect 300 clean exchanges, 150 keys, 150 jitter-only, 400 per random
loss rate, 25 per targeted loss and 10 per interruption duration.
Publish nearest-rank p50, p95, p99, maximum and per-round spread. Report
actual packets and drops. Count full exchanges and gaps at 250 ms
separately. A timing threshold alone cannot diagnose SDK rejection.

Require exact bytes, order and matched ACKs on completed exchanges.
Require no silent replay, leaked lease, privilege expansion or duplicate
open on failures. Require clean QUIC p95 within 3 ms of TCP and at least
30% lower median complete-reply latency on targeted tail loss. A long
outage can exceed an application deadline. Preserve and explain that result.

## Progress

| Step | State | Evidence or next action |
| --- | --- | --- |
| Research | Complete | Source and prior measurements checked. See [design](design.md). |
| Q1 | Next | Freeze vectors and record the current TCP baseline. |
| Q2 to Q6 | Pending | No production implementation or hardware evidence yet. |
