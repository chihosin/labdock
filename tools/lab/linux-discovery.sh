#!/bin/sh
# Drive the real ARM Linux service against synthetic sysfs, without USB nodes.
set -eu
exec docker run --rm -i --pull=never --platform linux/arm64 --network none \
    --read-only --tmpfs /tmp:exec,size=48m,mode=1777 --cap-drop=ALL --cap-add=SYS_CHROOT \
    --security-opt=no-new-privileges --cpus=1 --memory=128m --memory-swap=128m \
    --mount "type=bind,src=${LABDOCK_ARM_BIN:-$PWD/target/aarch64-unknown-linux-musl/release/labdock},dst=/labdock,readonly" \
    --entrypoint timeout node:22-bookworm-slim 15 sh -se <<'INNER'
umask 077
root=/tmp/host
usb=$root/sys/bus/usb/devices
tty=$root/sys/class/tty/ttyACM0
mkdir -p "$tty" "$usb/1-1" "$usb/1-1.2/1-1.2:1.0" "$root/sys/bus/usb/drivers/cdc_acm"
cp /labdock "$root/labdock"
chmod 700 "$root/labdock"
device() {
    path=$1
    shift
    for pair in busnum=1 bcdDevice=0100 version=2.00 bDeviceSubClass=00 bDeviceProtocol=01 "$@"; do
        echo "${pair#*=}" >"$usb/$path/${pair%%=*}"
    done
}
device 1-1 devnum=2 devpath=1 idVendor=05e3 idProduct=0610 bDeviceClass=09
device 1-1.2 devnum=3 devpath=1.2 idVendor=303a idProduct=1001 bDeviceClass=00 serial=12:34:56:78:90:12
ln -s /sys/bus/usb/devices/1-1.2/1-1.2:1.0 "$tty/device"
ln -s /sys/bus/usb/drivers/cdc_acm "$usb/1-1.2/1-1.2:1.0/driver"
# A hub string can be unavailable throughout child enumeration.
mkfifo "$usb/1-1/manufacturer"
addr=127.0.0.1:48123
chroot "$root" /labdock serve --no-tui --bind "$addr" >/tmp/ready &
pid=$!
trap 'kill "$pid" 2>/dev/null || true' EXIT
for i in $(seq 1 40); do
    grep -q '"event":"ready"' /tmp/ready && break
    sleep .05
done
query() {
    timeout 4 /labdock --endpoint "$addr" --json list >/tmp/result 2>&1
}
query
grep -q '"path":"/dev/ttyACM0"' /tmp/result
# A second board without a driver still makes the identity ambiguous.
mkdir "$usb/1-1.3"
device 1-1.3 devnum=4 devpath=1.3 idVendor=303a idProduct=1001 bDeviceClass=00 serial=12:34:56:78:90:12
query
grep -Fq '"interfaces":[]' /tmp/result
mv "$usb/1-1.3" /tmp/removed
# A blocked target must fail discovery, then recover without a restart.
mkfifo "$usb/1-1.2/manufacturer"
if query; then exit 1; fi
grep -q discovery_failed /tmp/result
mv "$usb/1-1.2/manufacturer" /tmp/blocked
echo Espressif >/tmp/blocked
query
grep -q '"path":"/dev/ttyACM0"' /tmp/result
kill -0 "$pid"
INNER
