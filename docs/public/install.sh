#!/bin/sh
# SPDX-FileCopyrightText: 2026 Chiho Sin
# SPDX-License-Identifier: GPL-3.0-or-later
# Resolve a channel once, then run only the matching, verified installer.
set -eu

fail() {
    printf 'LabDock: %s\n' "$*" >&2
    exit 1
}

fetch() {
    curl -qfsSL --proto '=https' --proto-redir '=https' --connect-timeout 10 \
        --max-time 60 --max-filesize 1048576 -o "$2" "$1"
}

bootstrap() {
    channel=stable
    if [ "${1:-}" = --channel ]; then
        channel=${2:-}
        [ -n "$channel" ] || fail "expected stable, main or nightly"
        shift 2
    fi
    case "$channel" in stable|main|nightly) ;; *) fail "unknown channel" ;; esac
    umask 077
    tmp=$(mktemp -d "${TMPDIR:-/tmp}/labdock.XXXXXXXX")
    trap 'rm -rf "$tmp"' EXIT
    trap 'exit 1' HUP INT TERM
    base=https://github.com/chihosin/labdock/releases
    if [ "$channel" = stable ]; then
        fetch "$base/latest/download/SHA256SUMS" "$tmp/sums" || fail "no stable release available"
        version=$(sed -n 's/^[0-9a-f]*  labdock-\([0-9.]*\)-source\.tar\.gz$/\1/p' "$tmp/sums")
        [ "$(printf '%s' "$version" | grep -Ec '^[0-9]+\.[0-9]+\.[0-9]+$')" = 1 ] || fail "invalid stable version"
        case "$version" in *[!0-9.]*) fail "ambiguous version" ;; esac
        expected=$(awk '$2=="install.sh" && NF==2 {print $1}' "$tmp/sums")
        url=$base/download/v$version/install.sh
    else
        index=https://labdock.chihosin.ink/channels/$channel.json
        fetch "$index" "$tmp/index" || fail "channel unavailable"
        # The publisher writes a single canonical JSON line.
        version=$(sed -n 's/^{"schema":1,"version":"\([a-z0-9.-]*\)","sha256":"[0-9a-f]*"}$/\1/p' "$tmp/index")
        expected=$(sed -n 's/^.*"sha256":"\([0-9a-f]*\)"}$/\1/p' "$tmp/index")
        printf '%s\n' "$version" | grep -Eq "^[0-9]+[.][0-9]+[.][0-9]+-$channel[.][0-9]+[.][0-9]+[.]g[0-9a-f]{40}$" || fail "invalid build"
        [ "$(cat "$tmp/index")" = "{\"schema\":1,\"version\":\"$version\",\"sha256\":\"$expected\"}" ] || fail "invalid channel index"
        url=$base/download/$channel-builds/v$version-install.sh
    fi
    [ "${#expected}" = 64 ] || fail "missing or duplicate installer digest"
    case "$expected" in *[!a-f0-9]*) fail "invalid installer digest" ;; esac
    if ! fetch "$url" "$tmp/install.sh"; then
        fail "installer unavailable, retry with the current channel index"
    fi
    if command -v sha256sum >/dev/null 2>&1; then
        actual=$(sha256sum <"$tmp/install.sh" | awk '{print $1}')
    else
        actual=$(shasum -a 256 <"$tmp/install.sh" | awk '{print $1}')
    fi
    [ "$actual" = "$expected" ] || fail "installer checksum mismatch"
    sh "$tmp/install.sh" "$@"
}
bootstrap "$@"
