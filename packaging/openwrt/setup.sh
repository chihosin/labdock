#!/bin/sh
# Run inside the checked release archive. procd owns the service lifecycle.
set -eu
umask 077
# Tests substitute a private root here. Never read it from the environment.
prefix=''
bin=$prefix/usr/lib/meshbus-labdock
base=$prefix/etc/meshbus-labdock
init=$prefix/etc/init.d/meshbus-labdock
rpc=$prefix/etc/init.d/rpcd
lock=$prefix/tmp/meshbus-labdock-install.lock
bind=${1:-}
remove=0
if [ "$bind" = --uninstall ]; then remove=1; bind=; fi
ticket=$bin/install.drain
receipt=$bin/installed.sha256
fresh=0
reuse=0
luci=0
backup=
switching=0
starting=0

fail() {
    echo "LabDock: $*" >&2
    exit 1
}

field() {
    printf '%s\n' "$1" | jsonfilter -e "@.$2"
}

status() {
    snapshot=$(echo '{}' | "$bin/labdock" rpcd call status) || return 1
    [ "$(field "$snapshot" ok)" = true ] &&
        [ "$(field "$snapshot" running)" = true ] &&
        [ "$(field "$snapshot" endpoint)" = "$bind" ] &&
        [ -n "$(field "$snapshot" instance)" ]
}

idle() {
    # Minimal BusyBox tr treats POSIX character classes as literal bytes.
    [ "$(field "$snapshot" pending)" = 0 ] || return 1
    if [ "$(field "$snapshot" tasks | tr -d ' \t\r\n')" != '[]' ]; then
        # Status includes retained terminal records. Unknown states block the switch.
        states=$(field "$snapshot" 'tasks[*].state') || return 1
        [ -n "$states" ] || return 1
        for state in $states; do
            case "$state" in succeeded|failed|interrupted) ;; *) return 1 ;; esac
        done
    fi
    [ -z "$(field "$snapshot" 'interfaces[*].operation' | grep -v '^null$')" ]
}

owner_action() {
    revision=$(field "$snapshot" revision)
    case "$revision" in ''|*[!a-f0-9-]*) fail "invalid owner revision" ;; esac
    reply=$(printf '{"revision":"%s","idle_only":true}\n' "$revision" | "$bin/labdock" rpcd call "$1")
    [ "$(field "$reply" ok)" = true ] || fail "owner refused $1; inspect the service before retrying"
}

check_idle() {
    idle || fail "active work or pending receipts; retry when idle"
    previous=$(field "$snapshot" instance)
    draining=$(field "$snapshot" draining)
    if [ "$draining" != false ]; then
        [ "$draining" = true ] && [ -f "$ticket" ] &&
            [ "$(cat "$ticket")" = "$previous $(field "$snapshot" revision)" ] ||
            fail "service was drained outside this installation"
    fi
}

stop_idle() {
    if [ "$draining" = false ]; then
        owner_action drain
        status && [ "$(field "$snapshot" instance)" = "$previous" ] &&
            [ "$(field "$snapshot" draining)" = true ] || fail "check the drained service"
        printf '%s %s\n' "$previous" "$(field "$snapshot" revision)" >"$ticket"
        idle || fail "new work in progress; retry when idle"
    fi
    owner_action stop
    rm -f "$ticket"
}

link_cli() {
    entry=$prefix/usr/bin/labdock
    if [ ! -e "$entry" ] && [ ! -L "$entry" ]; then
        ln -s "$bin/labdock" "$entry"
    elif [ "$(readlink "$entry" 2>/dev/null || :)" != "$bin/labdock" ]; then
        echo "LabDock: leaving $entry unchanged; use $bin/labdock" >&2
    fi
}

replace_file() {
    (umask 022; mkdir -p "${2%/*}")
    stage=$(mktemp "$2.next.XXXXXX")
    cp "$1" "$stage"
    chmod "$3" "$stage"
    cmp "$1" "$stage"
    mv -f "$stage" "$2"
    stage=
}

# These paths come from the fixed component list below. Keep the original
# digests in this process even if a backup file changes after the switch.
checksums() (
    cd "$1" || exit 1
    sha256sum $originals
)

restore_files() {
    [ "$(checksums "$backup")" = "$expected" ] || return 1
    for item in $files; do
        dest=${item#*:}
        case " $originals " in
            *" ${dest#/} "*)
                stage=$(mktemp "$dest.restore.XXXXXX") || return 1
                cp -p "$backup$dest" "$stage" &&
                    cmp "$backup$dest" "$stage" && mv -f "$stage" "$dest" || return 1
                stage=
                ;;
            *) rm -f "$dest" || return 1 ;;
        esac
    done
    [ "$(checksums /)" = "$expected" ]
}

cleanup() {
    rc=$?
    trap - EXIT HUP INT TERM
    set +e
    if [ -n "${stage:-}" ]; then rm -f "$stage"; stage=; fi
    if [ "$switching" = 1 ]; then
        if [ "$starting" = 1 ] && ! "$init" stop; then
            echo "LabDock: stop failed, keeping installed files for manual recovery" >&2
            if [ -n "$backup" ]; then echo "LabDock: backup at $backup" >&2; fi
            rmdir "$lock"
            exit 1
        fi
        if [ "$fresh" = 0 ]; then
            echo "LabDock: backup at $backup" >&2
            if restore_files; then
                "$init" start || echo "LabDock: previous service failed to start" >&2
            else
                if [ -n "${stage:-}" ]; then rm -f "$stage"; fi
                echo "LabDock: rollback verification failed, restart withheld" >&2
                rmdir "$lock"
                exit 1
            fi
        else
            # Only remove the empty state directory. Never discard a new journal.
            for item in $files; do rm -f "${item#*:}"; done
            if [ "$reuse" = 0 ]; then
                rm -f "$base/address"
                rmdir "$base/state" "$base" "$bin" 2>/dev/null || :
            fi
        fi
        if [ "$luci" = 1 ]; then "$rpc" reload; fi
    fi
    rmdir "$lock"
    exit "$rc"
}

[ "$(id -u)" = 0 ] && [ -r "$prefix/lib/functions/procd.sh" ] || fail "run as root on OpenWrt with procd"
command -v jsonfilter >/dev/null || fail "jsonfilter is required"
if [ "$remove" = 0 ]; then
    sh -n meshbus-labdock.init
    ./labdock --version
fi
mkdir "$lock" || fail "another install may be running ($lock)"
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
for path in "$base" "$bin" "$init" "$base/state" "$base/address" "$bin/labdock" "$ticket" "$receipt"; do
    [ ! -L "$path" ] || fail "unexpected link at $path"
done
if [ -d "$base/state" ] && [ -f "$base/address" ] && [ -s "$base/address" ]; then
    if [ ! -e "$init" ] && [ ! -e "$bin/labdock" ] && [ "$remove" = 0 ] &&
        [ ! -e "$receipt" ] && [ ! -e "$prefix/tmp/meshbus-labdock-stage/admin.sock" ]; then
        fresh=1
        reuse=1
    elif [ ! -x "$init" ] || [ ! -x "$bin/labdock" ]; then
        fail "incomplete installation; inspect $bin and $init"
    fi
    saved=$(cat "$base/address")
    [ -z "$bind" ] || [ "$bind" = "$saved" ] || fail "upgrade cannot change the listener"
    bind=$saved
elif [ "$remove" = 0 ] && [ ! -e "$base" ] && [ ! -e "$bin" ] && [ ! -e "$init" ]; then
    fresh=1
    if [ -z "$bind" ]; then
        ip=$(ip -4 addr show dev tailscale0 | awk '$1 == "inet" {split($2, a, "/"); print a[1]; exit}')
        bind=$ip:48200
    fi
else
    fail "incomplete installation; inspect $base, $bin and $init"
fi
printf '%s\n' "$bind" | awk -F '[.:]' '
    $0 !~ /^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+:[0-9]+$/ || NF != 5 || $1 != 100 || $2 < 64 || $2 > 127 || $3 > 255 || $4 > 255 || $5 < 1 || $5 > 65535 {exit 1}
    {for(i=1;i<=5;i++) if ($i !~ /^(0|[1-9][0-9]*)$/) exit 1}
    END {if(NR!=1)exit 1}' || fail "expected a Tailscale IPv4:port"
ip -4 addr show dev tailscale0 | awk -v addr="${bind%:*}" '$1=="inet" {split($2,a,"/");if(a[1]==addr)found=1} END{exit !found}' ||
    fail "listener address unavailable on tailscale0"

files="labdock:$bin/labdock meshbus-labdock.init:$init"
if [ -d "$prefix/www/luci-static" ] && [ -x "$rpc" ]; then
    luci=1
    for file in /usr/libexec/rpcd/meshbus.labdock /usr/share/luci/menu.d/luci-app-meshbus-labdock.json \
        /usr/share/rpcd/acl.d/luci-app-meshbus-labdock.json /www/luci-static/resources/view/meshbus/labdock.js; do
        files="$files luci$file:$prefix$file"
    done
fi

components=
for item in $files; do components="$components ${item#*:}"; done
if [ "$remove" = 1 ]; then
    for component in $components; do
        [ -f "$component" ] && [ ! -L "$component" ] || fail "unexpected component $component"
    done
    [ -f "$receipt" ] && [ "$(sha256sum $components)" = "$(cat "$receipt")" ] ||
        fail "managed files changed or missing; inspect before removing"
    status || fail "cannot verify current service"
    check_idle
    stop_idle
    "$init" disable || fail "could not disable startup; files kept"
    entry=$prefix/usr/bin/labdock
    if [ "$(readlink "$entry" || :)" = "$bin/labdock" ]; then rm "$entry"; fi
    rm $components "$receipt"
    if [ "$luci" = 1 ]; then "$rpc" reload; fi
    echo "Removed LabDock service. Configuration, receipts and backups retained."
    exit 0
fi

changed=0
for item in $files; do
    src=${item%%:*}
    dest=${item#*:}
    [ -f "$src" ] && [ ! -L "$dest" ] || fail "invalid component $src"
    if [ -e "$dest" ]; then
        [ "$fresh" = 0 ] && [ -f "$dest" ] || fail "unexpected existing file $dest"
    fi
    cmp -s "$src" "$dest" || changed=1
done
if [ "$fresh" = 0 ]; then
    status || fail "cannot verify current service; start it before upgrading"
    if [ "$changed" = 0 ]; then
        [ "$(field "$snapshot" draining)" = false ] || fail "service is draining"
        sha256sum $components >"$receipt"
        link_cli
        echo "LabDock already installed and running"
        exit 0
    fi
    check_idle
    backup=$(mktemp -d "$bin/rollback.XXXXXXXX")
    originals=
    for item in $files; do
        dest=${item#*:}
        if [ -f "$dest" ]; then
            originals="$originals ${dest#/}"
            mkdir -p "$backup${dest%/*}"
            cp -p "$dest" "$backup$dest"
        fi
    done
    expected=$(checksums /)
    [ "$(checksums "$backup")" = "$expected" ] || fail "upgrade backup mismatch at $backup"
    printf '%s\n' "$expected" >"$backup/SHA256SUMS"
    stop_idle
    switching=1
else
    switching=1
    if [ "$reuse" = 1 ]; then
        mkdir -p "$bin"
    else
        mkdir "$base" "$base/state" "$bin"
        printf '%s\n' "$bind" >"$base/address"
    fi
fi
for item in $files; do
    dest=${item#*:}
    case "$dest" in
        "$bin/labdock") perm=700 ;;
        "$init"|*/libexec/rpcd/*) perm=755 ;;
        *) perm=644 ;;
    esac
    replace_file "${item%%:*}" "$dest" "$perm"
done
starting=1
"$init" start
n=0
until status && [ "$(field "$snapshot" draining)" = false ] &&
    [ "$(field "$snapshot" instance)" != "${previous:-}" ]; do
    n=$((n + 1))
    [ "$n" -lt 15 ] || fail "service startup failed"
    sleep 1
done
# Once the owner is healthy a client can connect. Never interrupt it for
# a UI or autostart error. Report the exact command to retry instead.
switching=0
sha256sum $components >"$receipt"
if [ "$fresh" = 1 ]; then "$init" enable || fail "running; retry $init enable"; fi
if [ "$luci" = 1 ]; then "$rpc" reload || fail "running; retry $rpc reload"; fi
link_cli
echo "LabDock running at $bind"
if [ -n "$backup" ]; then
    echo "Previous files: $backup"
    for old in "$bin"/rollback.????????; do
        [ "$old" != "$backup" ] && [ -d "$old" ] && [ ! -L "$old" ] || continue
        [ -f "$old/SHA256SUMS" ] && [ ! -L "$old/SHA256SUMS" ] || continue
        special=$(find "$old" ! -type d ! -type f -print) || continue
        [ -z "$special" ] || continue
        actual=$(checksums "$old" 2>/dev/null) || continue
        [ "$actual" = "$(cat "$old/SHA256SUMS")" ] || continue
        for f in $originals; do rm "$old/$f"; done
        rm "$old/SHA256SUMS"
        find "$old" -depth -type d -exec rmdir {} \; 2>/dev/null || :
    done
fi
