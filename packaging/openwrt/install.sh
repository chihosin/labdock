#!/bin/sh
# SPDX-FileCopyrightText: 2026 Chiho Sin
# SPDX-License-Identifier: GPL-3.0-or-later
# Run inside a private staging directory on the router after checking identity.
set -eu
umask 077
bin=/usr/lib/labdock
base=/etc/labdock
init=/etc/init.d/labdock
[ "$(id -u)" = 0 ] || exit 1
case "$(uname -m)" in aarch64|x86_64) ;; *) exit 1 ;; esac
[ -r /lib/functions/procd.sh ] || exit 1
for path in "$bin" "$base" "$init" /tmp/labdock-stage /etc/rc.d/[SK][0-9][0-9]labdock; do
    if [ -e "$path" ] || [ -L "$path" ]; then
        echo "Existing path $path, refusing first install" >&2
        exit 1
    fi
done
sha256sum -c SHA256SUMS
sh -n labdock.init
[ -s address ] || exit 1
mkdir "$bin"
trap 'rm -f "$bin/labdock"; rmdir "$bin"' EXIT
mkdir "$base"
trap 'rm -f "$bin/labdock" "$base/address"; rmdir "$base/state" "$base" "$bin" 2>/dev/null || :' EXIT
mkdir "$base/state"
cp labdock "$bin/labdock"
chmod 700 "$bin/labdock"
cp address "$base/"
cmp labdock "$bin/labdock"
"$bin/labdock" --version
# Link only a complete script. Start and enable are separate acceptance steps.
cp labdock.init "$base/init"
chmod 755 "$base/init"
ln "$base/init" "$init"
trap - EXIT
rm "$base/init"
