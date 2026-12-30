#!/usr/bin/env bash
# Build the two Mach-O targets on Linux. Never execute them in CI.
set -euo pipefail
target=${1:?Rust target required}
case "$target" in
    aarch64-apple-darwin) export MACOSX_DEPLOYMENT_TARGET=11.0 ;;
    x86_64-apple-darwin) export MACOSX_DEPLOYMENT_TARGET=10.15 ;;
    *) echo "Unsupported Darwin target $target" >&2; exit 2 ;;
esac

here=$(cd "$(dirname "$0")" && pwd)
test "$(zig version)" = 0.15.2
ziglib=$(dirname "$(command -v zig)")/lib
export SDKROOT="${CARGO_TARGET_DIR:-$PWD/target}/$target/sysroot"
lib=$SDKROOT/usr/lib
headers=$SDKROOT/usr/include
frameworks=$SDKROOT/System/Library/Frameworks
mkdir -p "$lib" "$headers/IOKit/hid" "$headers/IOKit/usb" "$headers/CoreFoundation"
for name in System m c; do
    ln -sf "$ziglib/libc/darwin/libSystem.tbd" "$lib/lib$name.tbd"
done
for name in CoreFoundation IOKit AppKit; do
    mkdir -p "$frameworks/$name.framework"
    ln -sf "$here/$name.tbd" "$frameworks/$name.framework/$name.tbd"
done
ln -sf "$here/libiconv.tbd" "$lib/libiconv.tbd"
for name in CoreFoundation/CoreFoundation IOKit/{IOKitLib,hid/IOHIDManager,hid/IOHIDKeys,usb/USBSpec}; do
    ln -sf "$here/hid.h" "$headers/$name.h"
done

export TARGET_CC="$here/cc.sh" TARGET_AR="zig ar"
export CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER=rust-lld
export CARGO_TARGET_X86_64_APPLE_DARWIN_LINKER=rust-lld
export DARWIN_ARCH=${target%%-*}
cargo build --release --locked --features quic --target "$target"
