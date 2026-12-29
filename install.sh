#!/bin/sh
# SPDX-FileCopyrightText: 2026 Chiho Sin
# SPDX-License-Identifier: GPL-3.0-or-later
# Install the combined LabDock client and host.
set -eu
release_url=''
release_version=''
release_prefix=''

release_hash() {
    case "$1" in
        # RELEASE_HASHES
        *) fail "no release asset for $1" ;;
    esac
}

fail() {
    printf '%s\n' "labdock installer: $*" >&2
    exit 1
}

hash_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum <"$1" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 <"$1" | awk '{print $1}'
    else
        fail "sha256sum or shasum required"
    fi
}

fetch() {
    curl -qfsSL --proto '=https' --proto-redir '=https' --connect-timeout 10 --max-time 300 -o "$2" "$1"
}

prune_releases() {
    for dir in "$root"/releases/*; do
        id=${dir##*/}
        [ "${#id}" = 64 ] && [ -d "$dir" ] && [ ! -L "$dir" ] || continue
        case "$id" in *[!a-f0-9]*) continue ;; esac
        [ "releases/$id" != "$1" ] && [ "releases/$id" != "$2" ] || continue
        [ -f "$dir/labdock" ] && [ ! -L "$dir/labdock" ] || continue
        [ "$(hash_file "$dir/labdock")" = "$id" ] || continue
        rm "$dir/labdock" && { rmdir "$dir" 2>/dev/null || :; }
    done
}

install_labdock() {
    mode= source_path= pin= target=auto bind_addr=
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --uninstall)
                [ -z "$mode" ] || fail "specify one action"
                mode=remove
                shift ;;
            --user|--openwrt)
                target=$1
                shift ;;
            --bind)
                case "${2:-}" in ''|-*) fail "missing Tailscale address" ;; esac
                bind_addr=$2
                shift 2 ;;
            --binary|--bundle|--url)
                [ -z "$mode" ] && [ -n "${2:-}" ] || fail "specify one source"
                mode=$1
                source_path=$2
                shift 2 ;;
            --sha256)
                [ -n "${2:-}" ] || fail "missing SHA256SUMS digest"
                pin=$2
                shift 2 ;;
            --help|-h)
                echo 'Remove the user executable and keep state: sh install.sh --uninstall'
                echo 'GitHub Release installer: sh install.sh [--user | --openwrt [--bind IP:PORT]]'
                echo 'Usage: sh install.sh [--binary FILE | --bundle DIR [--sha256 DIGEST] | --url HTTPS_BASE --sha256 DIGEST]'
                echo 'DIGEST is the SHA-256 of the bundle SHA256SUMS file.'
                return ;;
            *) fail "unknown argument $1" ;;
        esac
    done
    if [ -z "$mode" ] && [ -n "$release_url" ]; then
        mode=release
    elif [ -z "$mode" ]; then
        mode=--binary
        source_path=target/release/labdock
    fi
    case "$mode" in
        release) [ -z "$pin" ] || fail "release hashes are already pinned" ;;
        --url) [ -n "$pin" ] || fail "--url requires --sha256" ;;
        remove|--binary) [ -z "$pin" ] || fail "--sha256 requires --bundle or --url" ;;
    esac
    os=$(uname -s)
    case "$os" in Linux|Darwin) ;; *) fail "unsupported OS $os" ;; esac
    if [ "$mode" != --binary ] && [ "$mode" != remove ]; then
        case "$os/$(uname -m)" in
            Darwin/arm64) artifact=macos-arm64/labdock ;;
            Linux/aarch64|Linux/arm64) artifact=linux-arm64/labdock ;;
            Darwin/x86_64) artifact=macos-x86_64/labdock ;;
            Linux/x86_64|Linux/amd64) artifact=linux-x86_64/labdock ;;
            *) fail "no prebuilt binary for this architecture; build locally and use --binary" ;;
        esac
    fi

    umask 077
    if [ "$target" = auto ] && [ "$mode" = release ] && [ -f /etc/openwrt_release ]; then
        target=--openwrt
    fi
    if [ "$target" = --openwrt ]; then
        [ "$mode" = release ] && [ "$os" = Linux ] && [ -f /etc/openwrt_release ] ||
            fail "use the GitHub Release installer on OpenWrt"
        [ "$(id -u)" = 0 ] || fail "OpenWrt service installation requires root"
        tmp=$(mktemp -d /tmp/labdock-install.XXXXXXXX)
        trap 'rm -rf "$tmp"' EXIT
        trap 'exit 1' HUP INT TERM
        asset=labdock-openwrt-${artifact#linux-}
        asset=${asset%/labdock}.tar.gz
        fetch "$release_url/$release_prefix$asset" "$tmp/package.tar.gz"
        [ "$(hash_file "$tmp/package.tar.gz")" = "$(release_hash "$asset")" ] || fail "OpenWrt checksum mismatch"
        tar -xzf "$tmp/package.tar.gz" -C "$tmp"
        [ "$("$tmp/labdock" --version)" = "labdock $release_version" ] || fail "release version mismatch"
        (cd "$tmp" && sh setup.sh "$bind_addr")
        return
    fi
    [ -z "$bind_addr" ] || fail "--bind is for OpenWrt installation"
    case "${HOME:-}" in /*) ;; *) fail "set an absolute HOME" ;; esac
    bin=$HOME/.local/bin
    root=$HOME/.local/share/labdock
    [ ! -L "$root" ] && [ ! -L "$root/releases" ] || fail "unexpected link in $root"
    mkdir -p "$bin" "$root/releases"
    lock=$root/install.lock
    mkdir "$lock" 2>/dev/null || fail "install lock exists at $lock. Remove it only after confirming no installer is running."
    tmp=
    trap 'if [ -n "$tmp" ]; then rm -rf "$tmp"; fi; rmdir "$lock"' EXIT
    trap 'exit 1' HUP INT TERM
    entry=$bin/labdock
    if [ -e "$entry" ] || [ -L "$entry" ]; then
        [ -L "$entry" ] && [ "$(readlink "$entry")" = "$root/current/labdock" ] ||
            fail "$entry already exists and is not managed by this installer"
    fi
    prior=
    if [ -e "$root/current" ] || [ -L "$root/current" ]; then
        prior=$(readlink "$root/current") || fail "unexpected current directory"
        id=${prior#releases/}
        [ "$prior" != "$id" ] && [ "${#id}" = 64 ] || fail "unexpected current link"
        case "$id" in *[!a-f0-9]*) fail "unexpected current link" ;; esac
    fi
    if [ "$mode" = remove ]; then
        if [ -L "$entry" ]; then rm "$entry"; fi
        if [ -L "$root/current" ]; then rm "$root/current"; fi
        prune_releases "" ""
        echo "Removed LabDock user installation. State and receipts retained."
        return
    fi
    tmp=$(mktemp -d "$root/.install.XXXXXXXX")
    mkdir "$tmp/release"
    file=$tmp/release/labdock
    if [ "$mode" = --binary ]; then
        [ -f "$source_path" ] || fail "build with cargo build --release --locked or specify --bundle"
        cp "$source_path" "$file"
    elif [ "$mode" = release ]; then
        asset=labdock-${artifact%/labdock}
        fetch "$release_url/$release_prefix$asset" "$file"
        [ "$(hash_file "$file")" = "$(release_hash "$asset")" ] || fail "binary checksum mismatch"
    else
        if [ "$mode" = --url ]; then
            fetch "${source_path%/}/SHA256SUMS" "$tmp/sums"
        else
            cp "$source_path/SHA256SUMS" "$tmp/sums"
        fi
        if [ -n "$pin" ]; then
            [ "$(hash_file "$tmp/sums")" = "$pin" ] || fail "SHA256SUMS digest mismatch"
        fi
        expected=$(awk -v file="$artifact" '$2 == file && NF == 2 {print $1}' "$tmp/sums")
        [ "${#expected}" -eq 64 ] || fail "missing or duplicate checksum for $artifact"
        if [ "$mode" = --url ]; then
            fetch "${source_path%/}/$artifact" "$file"
        else
            cp "$source_path/$artifact" "$file"
        fi
        [ "$(hash_file "$file")" = "$expected" ] || fail "binary checksum mismatch"
    fi
    digest=$(hash_file "$file")
    [ "${#digest}" -eq 64 ] || fail "missing SHA-256"
    chmod 700 "$file"
    version=$("$file" --version)
    case "$version" in 'labdock '*) ;; *) fail "unexpected executable" ;; esac
    if [ "$mode" = release ]; then
        [ "$version" = "labdock $release_version" ] || fail "release version mismatch"
    fi
    release=$root/releases/$digest
    if [ -e "$release" ] || [ -L "$release" ]; then
        [ ! -L "$release" ] && [ ! -L "$release/labdock" ] && [ -x "$release/labdock" ] &&
            [ "$(hash_file "$release/labdock")" = "$digest" ] || fail "damaged installation $release"
    else
        if [ "$os" = Darwin ]; then
            mv -h "$tmp/release" "$release"
        else
            mv -T "$tmp/release" "$release"
        fi
    fi
    ln -s "releases/$digest" "$tmp/current"
    if [ "$os" = Darwin ]; then
        mv -fh "$tmp/current" "$root/current"
    else
        mv -fT "$tmp/current" "$root/current"
    fi
    if [ ! -L "$entry" ]; then
        ln -s "$root/current/labdock" "$entry"
    fi
    if [ "$prior" != "releases/$digest" ]; then
        prune_releases "releases/$digest" "$prior"
    fi
    visible=$(command -v labdock || :)
    if [ -n "$visible" ] && [ "$visible" != "$entry" ]; then
        echo "Warning: $visible takes precedence. Put $bin first on PATH." >&2
    fi
    printf 'Installed %s at %s\n' "$version" "$entry"
    case ":${PATH:-}:" in *:"$bin":*) ;; *) echo 'Add to your shell profile: export PATH="$HOME/.local/bin:$PATH"' ;; esac
}
install_labdock "$@"
