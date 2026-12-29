# Bounded serial use

For a shell that echoes input and returns a distinct, stable reply, use

```sh
labdock --profile "$HOST" --json --summary --selection "$RUN" --timeout-ms 10000 serial "$ID" --command "$CMD" --expect "$REPLY" --fail ERROR --end "$PROMPT"
```

Match the exact body between the echo and prompt. For a sequence replace
the command and its match options with `--steps FILE` or `--steps -`.
Supply a JSON array of 1 to 64 distinct exchanges, up to 64 KiB total.
For an unsigned decimal field replace `--expect "$REPLY"` with
`--expect-uint FIELD`. For example, `--expect-uint count` matches the
entire line `count=42` and returns JSON `value` 42. Use a fresh challenge
in the command. Do not pass a prefix to --expect. For other dynamic bodies
and protocol assertions use the SDK. Avoid --log and --duration with steps.
The run already keeps the private RX bytes.

```json
[{"seq":1,"send":"version","expect":"1.0","fail":"ERROR","end":"shell> ","timeout_ms":2000}]
```

Both --command and send append one LF. Supply no line endings. Inspect completed,
step, delivery and cleanup. On ambiguity stop. Use a fresh unique correlation
value where possible. No matching algorithm can distinguish identical replies
from an untrusted source.

For authorized observation use `serial ID --monitor --duration SECONDS`
with the summary flags. Add `--background` to leave one bounded reader.
Use `capture RUN --until TEXT --wait-ms N` to wait. Read private Base64
bytes with `capture RUN --limit N`, then pass the returned `--cursor`.
Only `capture RUN --stop --wait-ms 5000` requests that collector to stop.
A gap ends the stream. Never join bytes across generations. The default
64 MiB capture limit can be set explicitly with `--log-limit BYTES`.

Use the full client for separately authorized line control, reset or
bootloader entry. Confirm the effect independently. For an external tool
use `bridge serial ID --pty` for data or `--rfc2217` for line control.
Keep the endpoint private and close only your own bridge.
