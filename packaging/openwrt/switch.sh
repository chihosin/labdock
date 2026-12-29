#!/bin/sh
# SPDX-FileCopyrightText: 2026 Chiho Sin
# SPDX-License-Identifier: GPL-3.0-or-later
# Offline switch after drain and an explicit service stop. No state migration.
set -eu
umask 077
dir=/usr/lib/labdock
[ "$#" -eq 3 ] || { echo 'Usage: sh switch.sh CURRENT_SHA256 CANDIDATE CANDIDATE_SHA256' >&2; exit 1; }
[ -z "$(pidof labdock || :)" ] || exit 1
[ "$(sha256sum "$dir/labdock" | cut -d' ' -f1)" = "$1" ] || exit 1
[ "$(sha256sum "$2" | cut -d' ' -f1)" = "$3" ] || exit 1
tmp=$(mktemp "$dir/.next.XXXXXX")
trap 'rm -f "$tmp"' EXIT
cp "$2" "$tmp"
[ "$(sha256sum "$tmp" | cut -d' ' -f1)" = "$3" ] || exit 1
chmod 700 "$tmp"
"$tmp" --version
if [ ! -e "$dir/labdock-$1" ]; then ln "$dir/labdock" "$dir/labdock-$1"; fi
cmp "$dir/labdock" "$dir/labdock-$1"
mv -f "$tmp" "$dir/labdock"
