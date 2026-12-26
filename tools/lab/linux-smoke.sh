#!/bin/sh
set -eu
if [ "${1:-}" != --inside ]; then
    umask 077
    artifact="$PWD/target/aarch64-unknown-linux-musl/release/labdock"
    test -x "$artifact"
    exec docker run --rm --pull=never --platform linux/arm64 --network none \
        --read-only --user 65534:65534 --cap-drop=ALL --security-opt=no-new-privileges \
        --cpus=1 --memory=256m --memory-swap=256m --tmpfs /tmp:rw,nosuid,nodev,mode=1777 \
        --mount "type=bind,src=$artifact,dst=/labdock,readonly" \
        --mount "type=bind,src=$PWD/tools/lab/linux-smoke.sh,dst=/smoke,readonly" \
        --entrypoint /bin/sh node:22-bookworm-slim /smoke --inside
fi

test "$(uname -m)" = aarch64
test "$(id -u)" = 65534
sha256sum /labdock
stat -c %s /labdock
mkdir /tmp/empty
cd /tmp/empty
PATH='' /labdock --version
PATH='' /labdock serve --fixture-only --bind 127.0.0.1:0 --no-tui > /tmp/ready &
pid=$!
trap 'kill -TERM "$pid" 2>/dev/null || true' EXIT
for i in $(seq 1 100); do
    test -s /tmp/ready && break
    sleep 0.05
done
endpoint=$(sed -n 's/.*"endpoint":"\(127\.0\.0\.1:[0-9]*\)".*/\1/p' /tmp/ready)
test -n "$endpoint"
PATH='' /labdock --json --endpoint "$endpoint" list > /tmp/list
node -e '
const r=JSON.parse(require("fs").readFileSync("/tmp/list"));
if (r.event!=="inventory" || !r.fixture_only || r.interfaces.length!==32 || r.open_attempts!==0) process.exit(1);
console.log("inventory",r.interfaces.length);
'
grep -E '^(VmRSS|VmHWM|Threads):' "/proc/$pid/status"
test -z "$(cat "/proc/$pid/task/$pid/children")"
kill -TERM "$pid"
wait "$pid"
trap - EXIT
echo '{"case":"B01","fixture":"catalog","profile":"S","run":"arm-smoke"}' >/tmp/case
PATH='' /labdock lab run --case-file /tmp/case --out /tmp/catalog > /tmp/report
node -e '
const r=JSON.parse(require("fs").readFileSync("/tmp/report"));
const targets=r.catalog.targets;
if (r.hardware_qualified!==false || targets.map(t=>t.name).join(",")!=="nRF54L15,esp32c3,esp32c6,esp32s3") process.exit(1);
console.log("catalog",targets.length,JSON.stringify(targets[3].cores));
if (targets[3].cores.map(c=>c.name).join(",")!=="cpu0,cpu1") process.exit(1);
'
test -z "$(ls -A)"
echo 'ARM64 synthetic checks passed'

test ! -e /dev/bus/usb
test -z "$(find /dev -name 'ttyACM*' -print -quit)"
digest=$(sha256sum /labdock | cut -d' ' -f1)
# Reach USB selection with a well-formed identity in this disconnected container.
serial=$(printf '%s\n' synthetic | sha256sum | cut -d' ' -f1)
for mode in r2-pins r2-swd-id r2-inspect r2-echo c6-listen dap-info esp-tdo; do
    extra=''
    if [ "$mode" = r2-echo ]; then extra=',"baud":115200'; fi
    cat >/tmp/case <<JSON
{"case":"B01A","run":"no-device","profile":"L","fixture":"$mode","digest":"$digest","selection":{"port":"1-99","bus":1,"address":99,"tty":0,"serial_sha256":"$serial"}$extra}
JSON
    if PATH='' /labdock --json lab run --case-file /tmp/case --out "/tmp/$mode" >/tmp/result 2>&1; then
        exit 1
    fi
    grep -Eq 'missing hardware|No such file|failed to read' /tmp/result
    test ! -f "/tmp/$mode/record.json"
done
echo 'ARM64 missing device checks passed'

run=acaf1f61-1812-49ac-9d86-2688b66f91c1
mkdir -m 700 "/tmp/labdock-$run"
cd "/tmp/labdock-$run"
cat >case.json <<JSON
{"case":"B01A","run":"$run","profile":"L","fixture":"c6-session","digest":"$digest","selection":{"port":"1-99","bus":1,"address":99,"tty":0,"serial_sha256":"$serial"},"policy":{"count":4,"watch":[0,0,0,0],"samples":1,"step":false}}
JSON
reject_session() {
    if PATH='' /labdock --json lab run --case-file case.json --out "$1" ${3:+--case-sha256 "$3"} </dev/null > /tmp/result 2>&1; then
        exit 1
    fi
    grep -Eiq "$2" /tmp/result || { cat /tmp/result; exit 1; }
    test ! -f "$1/record.json"
}
if PATH='' /labdock --json lab run --case-file case.json --case-sha256 bad --out result >/tmp/result 2>&1; then exit 1; fi
grep -q 'staged case differs' /tmp/result
test ! -e result
reject_session result 'pinned case'
test ! -e result
case_hash=$(sha256sum case.json | cut -d' ' -f1)
reject_session other 'private single-use window' "$case_hash"
chmod 755 .
reject_session result 'private single-use window' "$case_hash"
chmod 700 .
reject_session result 'missing hardware|No such file|failed to read' "$case_hash"
reject_session result 'file exists' "$case_hash"
echo 'ARM64 C6 single-use checks passed'

run=7941bf86-e499-4983-86d1-dafe0337dc8d
mkdir -m 700 "/tmp/labdock-$run"
cd "/tmp/labdock-$run"
cat >case.json <<JSON
{"case":"B01A","run":"$run","profile":"L","fixture":"r2-system-reset","digest":"$digest","selection":{"port":"1-99","bus":1,"address":99,"tty":0,"serial_sha256":"$serial"}}
JSON
case_hash=$(sha256sum case.json | cut -d' ' -f1)
reject_session result 'pinned case'
test ! -e result
check_reset() {
    if printf '%s\n' "$1" | PATH='' /labdock --json lab run --case-file case.json --case-sha256 "$case_hash" --out "${3:-result}" >/tmp/result 2>&1; then exit 1; fi
    grep -Eiq "$2" /tmp/result || { cat /tmp/result; exit 1; }
    test ! -f result/record.json
}
check_reset "$run 0 r2-system-reset" 'private single-use window' other
check_reset "$run 0 r2-ficr" 'wrong R2 instruction'
check_reset "$run 0 r2-system-reset" 'file exists'
run=2111fbfc-072e-4653-bb32-991f37a975ab
mkdir -m 700 "/tmp/labdock-$run"
sed "s/7941bf86-e499-4983-86d1-dafe0337dc8d/$run/" case.json >"/tmp/labdock-$run/case.json"
cd "/tmp/labdock-$run"
case_hash=$(sha256sum case.json | cut -d' ' -f1)
check_reset "$run 0 r2-system-reset" 'missing hardware|No such file|failed to read'
check_reset "$run 0 r2-system-reset" 'file exists'
echo 'ARM64 R2 single-use checks passed'
