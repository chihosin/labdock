---
title: Check a serial reply or collect logs
description: Match a complete shell exchange, run a bounded sequence or collect UART output in the background.
---

Use a [shared console](../serial/) for interactive work. Use `--json --summary` when a script needs a result it can check. The examples assume the correct default host and an approved `SERIAL_ID` from [inventory](../hardware/#identity).

## Check one reply {#reply}

An exchange needs an idle, exclusive port. Opening the port can reset the board. Confirm the baud rate, exact command echo, expected body and prompt with the firmware owner. The following example assumes a shell that prints `1.0` on its own line after echoing `version` and ends with `shell> `, including the final space.

```sh
labdock --json --summary --timeout-ms 10000 serial "$SERIAL_ID" --strong-id --baudrate 115200 --command version --expect 1.0 --fail ERROR --end 'shell> '
```

`--strong-id` requires a fresh, exact, strongly identified ID. Use the full ID, even if you normally use an alias. Supply the command without a line ending. The CLI appends one LF. An `ack` confirms the host write. The client also checks the echo, **entire** body and prompt. An unexpected line can make the reply ambiguous.

Require `status` of `succeeded`, `completed` of `1` and `cleanup` of `closed`. For a single line like `count=42`, replace `--expect 1.0` with `--expect-uint count` and use the corresponding command. Read the numeric `value` on success.

## Run a sequence {#steps}

Use a reviewed JSON file of up to 64 KiB. Number 1 to 64 steps consecutively from 1. Each `send` must be distinct. Give each step a timeout of 1 to 300000 milliseconds. This example assumes the same shell as above.

```json
[
	{"seq":1,"send":"version","expect":"1.0","fail":"ERROR","end":"shell> ","timeout_ms":2000},
	{"seq":2,"send":"status","expect":"idle","fail":"ERROR","end":"shell> ","timeout_ms":2000}
]
```

Set `STEPS` to the file path. Do not combine exchanges with `--duration` or `--log`. The run already retains the received bytes privately.

```sh
labdock --json --summary serial "$SERIAL_ID" --strong-id --steps "$STEPS"
```

On failure, read `step`, `completed`, `delivery` and `error`. Stop on an unknown delivery or missing reply. Read the [saved run](../agent/#records) before deciding what remains.

## Collect output without typing {#capture}

To observe an **existing** shared console for 30 seconds, use `--watch`. A missing console ends the attempt. If opening the port is explicitly allowed, `--monitor` can start a new one.

```sh
labdock --json --summary serial "$SERIAL_ID" --watch --duration 30 --background
```

Save `run` from the `registered` response as `RUN_ID`. Registration only confirms that the collector started. Wait up to five seconds for a marker or request the first 1024 bytes in Base64.

```sh
labdock capture "$RUN_ID" --until ERROR --wait-ms 5000
labdock capture "$RUN_ID" --limit 1024
```

Check `matched` for the marker. Pass the returned `cursor` to `--cursor` on the next read. A `gap` ends the stream. Keep bytes on opposite sides of a gap separate. To stop your collector early, run the following and check `state` again if `pending` is true.

```sh
labdock capture "$RUN_ID" --stop --wait-ms 5000
```
