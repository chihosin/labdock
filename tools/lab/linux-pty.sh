#!/bin/sh
set -eu
umask 077
target=aarch64-unknown-linux-musl
deps="target/$target/release"
mkdir -p .runs
dir=$(mktemp -d "$PWD/.runs/pty.XXXXXXXX")
libc=$(find "$deps" -name 'liblibc-*.rlib' -print -quit)
test -n "$libc"
printf '#[path="%s/src/hardware/terminal.rs"] mod terminal;\n' "$PWD" > "$dir/test.rs"
rustc --test --edition 2024 --target "$target" --extern "libc=$libc" \
    -C linker=rust-lld -O "$dir/test.rs" -o "$dir/test"
chmod 755 "$dir/test"
exec docker run --rm --pull=never --platform linux/arm64 --network none \
    --read-only --user 65534:65534 --cap-drop=ALL --security-opt=no-new-privileges \
    --cpus=1 --memory=256m --memory-swap=256m \
    --mount "type=bind,src=$dir/test,dst=/test,readonly" \
    --entrypoint /test node:22-bookworm-slim --test-threads=1
