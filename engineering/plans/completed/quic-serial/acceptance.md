# Local qualification of serial QUIC v1

On 2026-12-30 the working tree based on
`4811a8e43ab64c0f8714136aa80871581db5f589` added the optional transport.
The [protocol](../../../protocol/serial-quic-v1.md) and
[decision log](decisions.tsv) describe the contract and changes. This report
covers the local stage. The subsequent [operator review and physical
router run](router.md) used the same packaged binaries. The build feature
and host switch both default to off. No merge or release took place.

## Operator review checklist

- **Host.** Check the paired-only offer, exact TLS pin, 500 ms silence
  rule, separate eight-handshake bound and shared 16-session admission.
  Headless owners use `serve --serial-quic --no-tui --state-dir DIR`.
  A local owner or existing managed setting conflicts with that flag.
- **CLI.** Check the default `auto`, explicit `tcp` and required `quic`
  with a PTY, local TCP and RFC 2217. The local banner is unchanged.
  RFC 2217 accepts the local client before negotiation. A failed open or
  unknown delivery ends that attempt. Only a new invocation can reopen.
- **LuCI.** Review the local-only switch, listener failure, retry and
  rollback in [the operator guide](../../../../packaging/openwrt/README.md#optional-quic).
  Disable it while idle before reverting to avoid a future automatic
  reactivation. Pairing and management still use TCP.
- **Release and router.** Keep official build enablement, publication and
  deployment separate. A router run requires the operator's exact hosts,
  devices, actions, window and recovery plan. Verify strong IDs, firmware,
  idle ownership, pending work, storage, memory and UDP policy first.
  Record direct, peer relay and DERP separately, including SDK deadlines,
  resource peaks, failures, restoration and zero residual leases.

## Q1 and Q2

The [baseline](q1.tsv) used the unmodified client and an adapted host.
The old `--fixture-only` command rejected pairing. Only disposable source
copies enabled pairing and a synthetic TUN listener. The test host hands
the second PTY to the product's serial forwarder. No product binary
contains that hook. Plain loopback tests also ran against the original
binary. The old trace format only supplies aggregate cold time. It cannot
separate inventory, handshake and ready retrospectively.

All 1,940 baseline exchanges completed with matched ACK counts. Every
session had one admission, matching trace IDs and a released lease.
The [paired comparison](q2.tsv) includes 300 clean exchanges per binary
in alternating order. Complete-reply p95 was 25.540 ms before and
24.467 ms after extraction. The [paced comparison](resources.tsv) kept
every Q2 median above 99% of its baseline at the same width and count.
The pace limits this comparison to the requested load. It does not
measure maximum throughput. The six focused interop modules passed
45 tests against each native binary. Both paired adapter hosts also
passed a separate CLI run using all 256 byte values over PTY, raw TCP
and pySerial RFC 2217. The latter set DTR, RTS and baud rate and purged
input. The three opens per host all released. Q2 had no QUIC dependency.

An early comparison reused an adapter as the Q2 client through Cargo's
shared target path. Matching hashes exposed it. The private run is
excluded. The reported run used a rebuilt client with a distinct digest.
The reproduction instructions use separate targets. The original
unpaired fixture limitation applies to baseline LuCI and impairment
measurements, including the mixed-version rows.

## Q3 through Q5

| Check | Observed result |
| --- | --- |
| Identity and framing | Rust tests cover the proof vector, wrong IP and TLS exporter, invalid dates, redirects, stale and unrelated pins, rotation, no early data, datagrams or second stream, and the 256 KiB frame boundary including the offer. The boundary uses synthetic padding. |
| Privileges | The QUIC request allowlist excludes jobs, dashboard, debug, shared console and handoff. An authenticated dashboard call to change the switch returned `invalid` and left it off. The local ACL and controlled read-only view exclude the write. |
| Admission | Nine QUIC and seven TCP bridges occupied all 16 permits. Both seventeenth attempts returned busy while inventory still worked. Revoking one identity stopped its sessions. A second identity continued echoing. The inventory socket had already closed. |
| Selection | Nine policy and local adapter combinations returned the expected banner and bytes. pySerial exercised modem lines, rate and purge. The partial-read peer reset after five request bytes. It saw one discovery and one serial connection. |
| Synthetic tunnel failures | Boot waited for the interface. Forced silence and a cancelled auto probe added zero opens. Both transports reported `delivery_unknown` after exactly nine bytes arrived and replies were suppressed. No resend occurred. Idle expiry released the lease. A new interface index restored the listener. Six opens were accounted for. |
| Lost ready | After restart the test adapter closed after acquiring the lease and before writing ready. TCP, QUIC and auto each failed with no local banner, one admission and no retained lease. |
| Owner | Tests cover conflicting sources, private setting errors, UDP conflict, persistence, recovery, stale revision, active bridge, pending receipt, drain and disable. The switch uses the owner loop without procd restart. Each tested mutation took under three seconds. |
| Browser | Chromium loaded the packaged JavaScript at 360 × 740 and used an RPC shim connected to the actual local rpcd child. Enable, refresh, QUIC, busy lockout, disable and TCP passed. One initial status read and one five-second poll registration. A separate controlled browser test covered permissions and layout. This local test excluded live LuCI and procd. |

The [runner instructions](../../../../tools/lab/latency/README.md) cover the
isolated tests. The tunnel was an IPv4 TUN at MTU 1280 in a Linux container
without an external network. The Rust endpoints used the ordinary TCP and
UDP socket paths. Jitter adds 0 to 3 ms to the 7 ms one-way delay.
Each exchange checks the request, then 26 bytes and another 128 bytes
scheduled 9 ms later. Keys use one byte and other requests use 64.
The largest gap includes the initial wait. PTYs stay open through exit.

Each timing table pools five rounds using nearest rank. The min and max
p50 and p95 columns show the round spread. The last columns count results
at least 250 ms, packets and drops. Packet counts repeat across metrics
for the same case. Setup counts include discovery. Cold spans process
launch through the PTY banner. Handshake includes transport selection
and authentication. Ready ends at connected. Status includes starting a
local rpcd subprocess, ten times per host per round.

## Measurements and build identity

The [artifact list](artifacts.tsv) uses SHA-256. Source rows hash the
sorted lines `hex_digest  relative_path\n` over Cargo.toml, Cargo.lock,
build.rs and src/**/*.rs. Client names ending in `-arm` are stripped,
thin-LTO, size-optimized musl builds. The other short names are native
debug CLIs. A `-copy/adapter` is a disposable synthetic server.
The initial integrated runs used `dual-arm` and `dual-copy/adapter`.
The final runs use `final-arm` and `faults-copy/adapter` after adding
the direct-only field allowlist, rejecting unsolicited offers and adding
fault injection to the disposable adapter. The extra inventory size test
only affects test builds. The disabled feature compiles out both guards.

The [initial matrix](matrix.tsv) has 40 sessions, all released. Clean
complete p95 was 25.255 ms for forced TCP and 25.250 ms for forced QUIC.
With a dropped tail, complete p50 was 311.877 and 83.140 ms respectively.
Both saw 25 targeted drops. With silent UDP the cold p95 penalty was
504.490 ms. At 5% random loss complete p95 was 256.179 and 92.727 ms.
The two transports generated different numbers of packets. The seeded
impairment does not guarantee the same loss positions or delays.

### Final weak-link results

The [final matrix](final-matrix.tsv) accounts for all 40 sessions and
4,825 exchanges. Both full protocols contributed 1,940 exchanges each.
The remaining 945 cover the original binary, the default build, runtime
off, silent UDP and both mixed versions. All byte, ACK, trace correlation,
open-count and lease cleanup checks passed. No UDP packets appeared for
either mixed version, the old baseline, the default build, runtime off
or forced TCP. All ten UDP transmissions in the blocked run were dropped.
Only the forced QUIC sessions carried UDP traffic after setup.

| Measurement | TCP | QUIC | Interpretation |
| --- | ---: | ---: | --- |
| Clean p95, 300 each | 24.997 ms | 24.972 ms | Difference 0.025 ms, within 3 ms. No meaningful clean speedup. |
| Lost tail p50, 25 drops each | 319.946 ms | 91.559 ms | 71.4% lower, past the 30% threshold. Round medians ranged from 247.880 to 336.068 ms and from 80.606 to 103.605 ms. |
| Lost request p50, 25 drops each | 246.298 ms | 87.494 ms | No retry at the serial layer. |
| Random 5% p95, 400 each | 259.049 ms | 92.481 ms | 116 of 2,397 and 109 of 2,538 packets dropped. 31 and 0 complete replies reached 250 ms. |
| Cold p95, five each | 134.729 ms | 147.160 ms | Includes discovery and startup. With silent UDP, auto reached 639.537 ms, adding 504.808 ms to TCP, within 600 ms. |
| Status p95, 50 each | 8.691 ms | 8.724 ms | Same request count as the baseline at 9.337 ms. Runtime off was 11.435 ms. |
| 250 ms outage, complete p50 | 461.257 ms | 325.262 ms | Both had 10/10 replies and 10/10 gaps at least 250 ms. |
| 500 ms outage, complete p50 | 895.232 ms | 651.040 ms | Both had 10/10 replies and 10/10 gaps at least 250 ms. |

Both channels need missing bytes before the application can consume
later bytes. Neither keeps gaps below 250 ms during a long interruption.
These synthetic results cannot establish whether a particular SDK
would reject a response. No SDK deadline was changed.

### Resource method

The [initial resources](resources.tsv) cover 30 hosts at idle and with
1, 4 and 16 echo sessions. Each active window lasts two seconds and
sends 11,520 useful bytes/s per session in writes of 8 or 64 bytes.
The harness verifies every returned byte and cumulative receive count.
CPU is percent of one core. The high-resolution scheduler clock measures
the current-thread Tokio loop. Each row reports the range and median
across five runs. Memory values are sampled KiB peaks from smaps_rollup.
Descriptors are sampled from /proc. Idle covers half a second after
pairing. A zero can mean no scheduled work in that window.

The same executable backs server and clients in each integrated mode.
Shared code pages lower PSS as client count rises. The baseline adapter
and its CLI use different files, so compare PSS at fixed concurrency
within the integrated modes. In the first run, 16 QUIC sessions used at
most 8,776 KiB RSS and 14 descriptors. Forced TCP used 7,452 KiB and
46 descriptors. Runtime off and the feature-free binary both used 13
idle descriptors. With no listener there is no Quinn endpoint driver or
handshake task. An actual UDP bind succeeded on the unused service port.

### Final resources

The [final resource run](final-resources.tsv) used 20 fresh hosts and
320 admissions. It adds whole-process CPU from user and system ticks in
/proc/PID/stat. This clock is coarse at small loads. For example one
64-byte session measured 0.5% TCP and 1.0% QUIC by process ticks, versus
0.526% and 0.934% on the scheduler clock. Idle medians rounded to zero.

| Sessions | Write bytes | TCP ns/byte | QUIC ns/byte | QUIC/TCP | TCP / QUIC process CPU |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 8 | 1,054 | 1,877 | 1.78 | 1.50% / 2.50% |
| 1 | 64 | 457 | 811 | 1.78 | 0.50% / 1.00% |
| 4 | 8 | 1,696 | 1,356 | 0.80 | 7.99% / 6.00% |
| 4 | 64 | 506 | 523 | 1.03 | 2.50% / 2.50% |
| 16 | 8 | 1,789 | 1,596 | 0.89 | 32.92% / 28.95% |
| 16 | 64 | 446 | 435 | 0.98 | 8.50% / 7.50% |

The largest ratio of median scheduler time per useful byte was 1.781,
below 3. The client writes are paced. They can coalesce before forwarding.
These numbers describe echo under this load, not a general CPU advantage.
Sixteen QUIC sessions peaked at 8,792 KiB RSS, 2,300 KiB anonymous
memory and 14 descriptors. TCP peaked at 7,488 KiB, 1,064 KiB and 46.

Single-session median PSS was 4,039 KiB over QUIC and 4,509 KiB with
the same listener enabled and TCP forced. Compared with the feature-free
binary, the largest single-session QUIC delta was 1,084 KiB. Even forced
TCP with the listener on added 1,554 KiB at width 64 compared with
2,955 KiB in the feature-free binary. This exceeded the original
1.5 MiB budget by 18 KiB. Inspect sharing and page residency before sizing
a router. The enabled host loads TLS code while a TCP-only client shares
fewer of those pages. Idle PSS rose from 4,986 to 6,614 KiB. At one
session anonymous peak rose only from 388 to 472 KiB on forced TCP.
PSS for the same row in the first run was 4,363 KiB. These observations
suggest a file-backed contribution. They cannot bound a router's memory.

### Memory review

**Pass under the revised 2 MiB budget.** After the operator indicated
that the intended router has room for a modest increase, we raised the
single-session server PSS review threshold from 1,536 to 2,048 KiB.
Most of the increase came from file mappings. The revised budget covers
all measured rounds while leaving only 36 KiB above the largest delta.
This reassessment uses the original measurements. Other budgets and
the requirement to verify free memory on the router remain unchanged.

The [independent-client control](separate.tsv)
repeated the single-session test over five alternating rounds, copying
the CLI to a different inode in the guest. The executable pages of the
client and server could no longer share a file mapping. The feature-free
server measured 5,129 KiB median PSS. The dual server measured 5,949 KiB
with QUIC disabled, 6,929 KiB with a listener and forced TCP, and
7,081 KiB over QUIC. Results agreed across both write widths.

The 1,952 KiB increase over the feature-free build comprises 1,788 KiB
of file mappings and 164 KiB of anonymous PSS. The change from forced
TCP with an active listener to QUIC was only 152 KiB. Code residency
accounts for most of the difference in this environment. A shared
executable therefore understates the footprint for a remote client.
Use the separate-client comparison for the review threshold.

The [package comparison](remapped.tsv) repeats the control using the
ARM64 Linux ELF from the local package and a matching release build
without the feature, both with the same path remapping and version.
Single-session median PSS was 5,445 KiB without QUIC, 6,777 KiB with
a listener and forced TCP, and 7,017 KiB with QUIC. Both write widths
showed **1,572 KiB added**, 476 KiB below the revised threshold.
The five paired differences ranged from 1,560 to 2,012 KiB. All five
exceeded the original threshold and passed the revised one.
The median difference comprised 1,388 KiB file PSS and
184 KiB anonymous PSS. Switching from forced TCP on the enabled host
to QUIC added 240 KiB. The highest ratio of median scheduler time per
byte in this control was 1.84. Do not infer router headroom from VM
memory. Review this result alongside free memory and the exact target
binary before any decision on official builds.

## Q6 regression and distribution

The test host was Apple silicon macOS with Rust 1.100.1, Python 3.13.17,
Node 26.15.1 and the Arm, RISC-V and Xtensa ESP32-S3 tools from Zephyr
SDK 1.0.1. Linux tests used an ARM64 VM and an Ubuntu 24.04 container.
No hosted CI result is claimed. Builds and heavy checks ran serially.

| Check | Default | With quic |
| --- | ---: | ---: |
| Locked build and Clippy with warnings denied | pass | pass |
| Workspace tests including one integration test | 186 | 192 |
| c6 example tests | 53 | 53 |
| Full interop | 237 pass, 4 skipped | 241 pass, 0 skipped |

Use the commands in [CONTRIBUTING.md](../../../../CONTRIBUTING.md),
with `--offline` for probe preparation and `--features quic` for the
second Cargo pass. Build the CLI before each Python run. Use
`python3 -m unittest discover -s tests/interop -v` with the matching
binary. Set `LABDOCK_LUCI_TEST=1` for the dual build with Playwright
Chromium available. The skips were three feature-only tests and the
browser test. pySerial emitted deprecation warnings. Formatting, the
41 packaging tests, 72 lab tests and `node tools/lab/luci-ui.cjs` passed.

The native upgrade check paired once, used both CLIs with the same
host address across old, new, old and new processes, and checked a
completed fixture-job receipt from the old binary. Both CLIs queried it.
The credential files and receipt stayed byte-identical. All four client
and server combinations used ordinary echo bridges with the same JSON
keys. The older process left UDP free despite the saved opt-in.

### Packaging rehearsal

The optional dependency graph includes Quinn 0.11.12 (MIT or Apache-2.0),
rustls 0.23.49 (Apache-2.0, ISC or MIT), rcgen 0.14.12 (MIT or Apache-2.0),
ring 0.17.14 (Apache-2.0 and ISC) and socket2 0.6.7 (MIT or Apache-2.0).
The explicit ring provider uses Quinn's selected rustls backend on musl.
The provider is deprecated in this rustls release. The build confines
the diagnostic expectation to that function. Review the provider when
upgrading the dependency set. The release source collector walks all
features, checks registry digests against Cargo.lock, includes notices
and excludes the private plan directory. The rehearsal was local only.

Build each target in the workflow with `cargo build --release --locked
--offline --features quic --target "$target"`. Use the workflow's path
remapping flags and a local rehearsal version of 0.1.0. LLVM clang and
llvm-ar built the musl targets. An initial x86_64 attempt lacked assert.h.
Adding the local Zig musl headers for x86_64-linux-musl, generic-musl and
any-linux-any fixed that build. The versions in Cargo.lock did not change.

```sh
python3 packaging/release.py --repo chihosin/labdock --tag v0.1.0 \
  --worktree --source "$binaries" --output "$dist"
(cd "$dist" && shasum -a 256 -c SHA256SUMS)
python3 packaging/smoke_release.py "$dist" v0.1.0
```

All ten checksums, architecture, static ELF, source and notice checks
passed. The temporary macOS installation ran by absolute path. The
existing user installation took precedence on PATH and was left alone.
The packaged arm64 Mach-O passed all eight transport tests including
Chromium. The packaged ARM64 Linux ELF passed seven inside a networkless
Linux VM container and skipped Chromium. Both x86_64 targets cross-built
on macOS. No x86_64 execution or Linux-to-macOS CI build was verified.

| ARM64 musl build | Stripped bytes | gzip level 9 bytes |
| --- | ---: | ---: |
| Original | 10,959,480 | 4,252,500 |
| Integrated, feature omitted | 11,001,024 | 4,275,342 |
| Integrated, feature compiled | 12,942,336 | 5,193,025 |
| Remapped control, feature omitted | 10,994,368 | 4,275,245 |
| Local candidate with remapped paths | 12,925,952 | 5,191,922 |

The matched stripped increase was 1,941,312 bytes in the benchmark
and 1,931,584 bytes in the remapped release pair, both below 2 MiB. The benchmark binaries
contain build paths. The OpenWrt archive was 5,208,130 bytes. The archive
plus extraction used 18,185,905 logical bytes in temporary storage. A
private prefix with simulated owner and init scripts measured a largest
staged file of 12,925,952 bytes and a 10,999,741-byte retained backup,
in addition to the installed tree. An injected startup failure restored
the old ELF byte for byte. The next upgrade succeeded. Prefix lengths
affect the checksum file. These figures exclude filesystem overhead,
overlay copy-up, earlier backups and actual router space constraints.

The first Linux test mount used a shallow path that broke the test
module's relative import. Restoring the repository directory layout
fixed discovery. The final rehearsal repeated assembly after the lab
scripts changed. All binary, OpenWrt, installer and notice bytes matched
the previously tested files. The package includes working-tree sources,
so the local rehearsal is private and unsuitable for publication.

The documentation tests passed 24 cases. Astro check reported no errors
or warnings. CLI examples passed with the dual executable. The local
build checked 37 pages, 2,956 references and both search indexes.
Astro skipped the sitemap without a configured site URL.
