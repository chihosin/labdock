# Contributing to LabDock

Use a small, focused change with a failing regression test for a bug.
Describe the effect on clients, running services and stored receipts.
Preserve existing CLI and JSON behavior unless a change is intentional
and documented. Contributions must be available under GPL-3.0-or-later.
Keep upstream license notices with third-party material.

## Local tests

Use the Rust toolchain pinned in the [workflow](.github/workflows/release.yml),
Python 3.11 or newer and a writable temporary directory. Run heavy checks
one at a time. Start in the repository root.

```sh
python3 packaging/probes.py
cargo fmt --all -- --check
cargo build --locked
cargo test --workspace --locked -- --test-threads=1
cargo test --locked --example c6 -- --test-threads=1
cargo clippy --workspace --all-targets --locked -- -D warnings
python3 -m unittest discover -s packaging
python3 -m unittest discover -s tools/lab
python3 -m unittest discover -s tests/interop -p test_installation.py
```

CI executes Linux tests and cross-compiles both macOS binaries on Ubuntu.
For a quick [local Mac check](packaging/README.md#macos-builds-and-local-checks)
of a trusted main or tag build, run `python3 packaging/check_macos.py RUN_ID`
from the matching commit. Keep the printed digest with the test result.

For the complete interop suite, add the Zephyr SDK GNU tool directories
for `arm-zephyr-eabi`, `riscv64-zephyr-elf` and
`xtensa-espressif_esp32s3_zephyr-elf` to PATH. The tests use GDB,
the assembler and linker on synthetic targets. Run
`python3 -m unittest discover -s tests/interop`. The optional historical
Python SDK comparisons require private reference inputs and are outside
the release test suite.

The [release guide](packaging/README.md) covers local packaging and
recovery. A release needs the matching sources, license notices, passing
tests and a reviewed changelog. Never include credentials, local logs,
host identities, lab journals or private firmware in a change.

## Hardware tests

Use the [synthetic service](README.md#try-the-synthetic-service) by default.
Before a physical test, agree on the exact host, devices, actions and
time window with the operator. Record a recovery plan. Check ownership,
USB identity and pending work again immediately before each action.
Stop on a mismatch. Never erase a device, replace a service, reset a host
or alter network configuration without permission for that operation.

Keep raw evidence private. Report the target, host architecture, version,
operation, verification method and any untested cases. A simulated test
does not qualify physical behavior. Reconcile an interrupted job by its
original receipt before reusing a device.
