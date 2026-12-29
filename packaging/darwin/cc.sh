#!/bin/sh
set -eu
# cc-rs passes a Clang target. Zig uses its own spelling and deployment version.
for arg in "$@"; do
    shift
    case "$arg" in
        --target=*-apple-*|-mmacosx-version-min=*) ;;
        *) set -- "$@" "$arg" ;;
    esac
done
exec zig cc -target "$DARWIN_ARCH-macos.$MACOSX_DEPLOYMENT_TARGET" -I"$SDKROOT/usr/include" "$@"
