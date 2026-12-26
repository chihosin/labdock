# ESP32-S3 console fixture

This standalone Zephyr application uses native USB Serial/JTAG on an
ESP32-S3 with 4 MiB flash. It replaces the dual-core heartbeat application
on a dedicated test board. It does not implement the heartbeat Q query.

## Try the shell

Select the verified serial interface in `labdock dashboard`. Press M
to watch, then W to take or request input.
Wait for **Interactive**, then press Enter to see `s3:~$ `.

- `help` lists shell commands. Try Tab completion and Up for history.
- `lab status` prints the board, transport and uptime.
- `lab echo hello` echoes the argument.
- `lab scroll` prints 64 colored lines. The sample warnings and errors
  are deliberate. Check that the footer stays visible throughout.

Press Ctrl+T then H, page back with K and forward with J, and press
Space to return to live output. Ctrl+] returns to Dashboard.

## Build only

From the repository root with the Zephyr Python environment active,
Zephyr SDK 1.0.1 installed and the sibling Zephyr and Espressif HAL
checkouts available, choose an empty build directory.

```sh
export ZEPHYR_BASE="$(cd ../zephyr && pwd)"
out="$PWD/.runs/s3-shell-build"
cmake -GNinja -S tools/lab/s3-shell -B "$out" \
  -DBOARD=esp32s3_devkitc/esp32s3/procpu \
  -DDTC_OVERLAY_FILE="$PWD/tools/lab/s3-shell/app.overlay" \
  -DZEPHYR_MODULES="$(cd ../modules/hal/espressif && pwd)" \
  -DPython3_EXECUTABLE="$(command -v python)"
cmake --build "$out" -j1
esptool --chip esp32s3 image-info "$out/zephyr/zephyr.bin"
```

Before programming, follow the [lab procedure](../../../CONTRIBUTING.md#hardware-tests)
for board identification, write scope, authorization and recovery material.
