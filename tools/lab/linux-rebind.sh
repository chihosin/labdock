#!/bin/sh
set -eu
# Only the disposable container can change its own isolated network devices.
exec docker run --rm -i --pull=never --platform linux/arm64 --network none \
    --read-only --tmpfs /tmp:size=4m,mode=1777 --cap-drop=ALL --cap-add=NET_ADMIN \
    --security-opt=no-new-privileges --cpus=1 --memory=256m --memory-swap=256m \
    --mount "type=bind,src=${LABDOCK_ARM_BIN:-$PWD/target/aarch64-unknown-linux-musl/release/labdock},dst=/labdock,readonly" \
    --entrypoint sh redis:8.2-alpine -se <<'INNER'
umask 077
export HOME=/tmp
addr=100.85.0.77
test "$(ls /sys/class/net)" = lo
ip link add name tailscale0 type dummy
ip link set tailscale0 up
ip addr add "$addr/32" dev tailscale0
mkdir /tmp/state /tmp/staging
/labdock --json serve --mode auto --no-tui --wait-network --bind "$addr:48200" \
    --state-dir /tmp/state --staging-dir /tmp/staging >/tmp/status &
pid=$!
trap 'kill "$pid" 2>/dev/null || true' EXIT
for i in $(seq 1 50); do
    grep -q '"event":"ready"' /tmp/status && break
    sleep .1
done
grep -q '"event":"ready"' /tmp/status

# Deliver local TCP to a new index. An unrelated interface with the
# selected IP must stay closed until it becomes the named tunnel.
ip link del tailscale0
ip addr add "$addr/32" dev lo
probe() {
    /labdock --endpoint "$addr:48200" --json list >/tmp/out 2>&1 || true
}
sleep 3
probe
grep -q 'Connection refused' /tmp/out
ip addr del "$addr/32" dev lo
ip link set lo down
ip link set lo name tailscale0
ip addr add "$addr/32" dev tailscale0
ip link set tailscale0 up
for i in $(seq 1 20); do
    probe
    grep -q pairing_required /tmp/out && break
    sleep .25
done
cat /tmp/out
grep -q pairing_required /tmp/out
kill -0 "$pid"
test "$(grep -c '"event":"ready"' /tmp/status)" = 1
INNER
