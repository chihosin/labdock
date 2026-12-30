# Reproduce the serial transport checks

Run these tests on disposable hosts. Use the Cargo toolchain and prepared
probe sources from CONTRIBUTING.md. Keep raw output, pairing state and all
modified binaries private. Never install an adapter as a service.

## Build the synthetic host

Use a clean directory for each source and feature combination. Build an
unmodified client first, with a separate target directory from the adapter.
Set `target=aarch64-unknown-linux-musl` on ARM64 Linux. Cross builds from
macOS need a target C compiler and archiver for ring. Set
`CC_aarch64_unknown_linux_musl` to LLVM clang and
`AR_aarch64_unknown_linux_musl` to llvm-ar. The repository config uses
rust-lld. Omit the feature for the previous version and the default build.

```sh
cargo build --locked --release --target "$target" --features quic
cp "target/$target/release/labdock" "$out/client"
mkdir -p "$copy/.local"
cp -R src Cargo.toml Cargo.lock build.rs .cargo "$copy/"
for file in .agents west LICENSE packaging install.sh .local/probes; do
    ln -s "$PWD/$file" "$copy/$file"
done
touch "$copy/.lab-copy"
python3 tools/lab/latency/adapter.py "$copy"
(cd "$copy" && CARGO_TARGET_DIR="$copy/target" cargo build --locked --release --target "$target" --features quic)
cp "$copy/target/$target/release/labdock" "$out/adapter"
! cmp -s "$out/client" "$out/adapter"
```

Use absolute, fresh `copy` and `out` paths. For an older checkout run
the current adapter script by absolute path. The adapter enables pairing
on the historical echo fixture, uses the private tunnel listener and routes
the fixture lease to the real serial forwarder when TEST_PTY is present.
TEST_DROP_READY ends the fixture session immediately after admission.
Neither variable has any effect in the product.

## Run in an isolated Linux VM or container

Use a private directory of binaries as `bin`. Put the old client and adapter
in `base/`, the feature-free pair in `off/` and the dual pair in `dual/`.
An Ubuntu 24.04 image with python3, python3-serial and iproute2 works.
These commands create a TUN device and change routes only inside a new
network namespace. Do not run weak.py or faults.py on a shared network.

```sh
run_isolated() {
  docker run --rm --network none --cap-add NET_ADMIN --device=/dev/net/tun \
    --sysctl net.ipv4.conf.all.accept_local=1 --sysctl net.ipv4.conf.all.rp_filter=0 \
    -e LABDOCK_ISOLATED=1 -v "$bin:/b:ro" -v "$PWD/tools/lab/latency:/lab:ro" \
    "$image" python3 "$@"
}
run_isolated /lab/weak.py 5 /b/base/client,/b/base/adapter,base,full >q1.jsonl
run_isolated /lab/weak.py 5 \
  /b/base/client,/b/base/adapter,base,60 /b/off/client,/b/off/adapter,off,60 \
  /b/dual/client,/b/dual/adapter,disabled,60 \
  /b/dual/client,/b/dual/adapter,tcp,full /b/dual/client,/b/dual/adapter,quic,full \
  /b/dual/client,/b/dual/adapter,blocked,3 \
  /b/dual/client,/b/base/adapter,newold,3 /b/base/client,/b/dual/adapter,oldnew,3 >matrix.jsonl
run_isolated /lab/faults.py /b/dual/client /b/dual/adapter
run_isolated /lab/resources.py 5 \
  /b/base/client,/b/base/adapter,base /b/off/client,/b/off/client,off \
  /b/dual/client,/b/dual/client,disabled /b/dual/client,/b/dual/client,tcp \
  /b/dual/client,/b/dual/client,quic >resources.jsonl
for run in q1 matrix resources; do
  python3 tools/lab/latency/summarize.py "$run.jsonl" >"$run.tsv"
done
```

The runners reverse the argument order on alternate rounds. Keep Python
assertions enabled. Check the exit status of each command and the expected
modes before using the summary. Compare a refactor by using the base and
refactored pairs with 60 clean exchanges each and adding both to resources.
Run upgrade.py separately with native, unmodified binaries.

```sh
PYTHONPATH=tests/interop python3 tools/lab/latency/upgrade.py "$old" "$new"
```

For a size and rollback check, give staging.py a previous ARM64 ELF and
the candidate OpenWrt tarball. It uses a private prefix, real executable
bytes and the packaging tests' simulated owner and init actions. Check
logical byte counts separately from filesystem allocation and router
headroom. It exercises failed startup, verified restore and normal upgrade.

```sh
PYTHONPATH=packaging python3 tools/lab/latency/staging.py "$previous" "$bundle"
```

The default resource test models a host and clients launched from
the same file. To isolate the guest's executable-page sharing, repeat
with a separate copy for the client and only one live bridge. Compare
Pss_File and Pss_Anon at the same write size and count.

```sh
run_isolated /lab/resources.py --separate-client 5 \
  /b/off/client,/b/off/client,off /b/dual/client,/b/dual/client,disabled \
  /b/dual/client,/b/dual/client,tcp /b/dual/client,/b/dual/client,quic >separate.jsonl
python3 tools/lab/latency/summarize.py separate.jsonl >separate.tsv
```
