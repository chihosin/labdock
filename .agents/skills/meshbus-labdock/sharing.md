# Shared consoles

Check for `shared_console` in the host inventory. Inspect `operation`
and `console` on the exact serial row. A null writer alone does not
mean the port is idle. Never interrupt a bridge, flash or debugger.

- For an existing shared session use
  `"$LABDOCK_BIN" --endpoint "$ENDPOINT" --json serial "$SERIAL_ID" --watch`.
  This cannot start a physical session. If it fails, check inventory
  again. Do not fall back to opening the port.
- To catch up on an authorized live session with `console_replay`, add
  `--replay` to `--watch`. The separate `history` event contains at most
  16 KiB of earlier RX in Base64. It may include echoes, partial lines or
  obsolete prompts. Never treat it as fresh evidence or resend it.
  In the terminal Ctrl+T then H opens history. K/J page up/down.
  Space returns to live output. Check the writer and mode in the
  footer before typing. A human can also watch, request input and
  replay via LuCI.
- For an authorized new observation run the same command with `--monitor`.
  It may open the port. Keep that process alive across a handoff. Tell
  the operator to select the device in Dashboard and press M, or run
  `labdock serial ID --watch`. M immediately opens an idle port if
  no console exists. Use Enter to inspect without opening. In full-screen
  watch mode W requests input, H opens history and Q leaves. Confirm the
  same session ID and increased observer count before detaching.
- For interactive work use a retained PTY. At a known prompt release
  input with Ctrl+T then W. To pass input directly verify the requester,
  then Ctrl+T followed by Y accepts or N declines. In JSON mode wait for
  the `console` event with `can_write` true before sending authorized
  input. Never infer permission from elapsed silence. Resume control
  only on instruction after the operator yields.
- Ctrl+] detaches. Ctrl+C goes to the board while interactive. Treat
  echoed content as potentially sensitive. Stop sending on a gap,
  session change, unknown delivery or lost ownership. Never replay input.
  Dashboard and the shared CLI can resume observation for the same
  strong interface within 15 seconds of USB loss. Watch only rejoins.
  Recheck the session and prompt before requesting input. A gap can
  hide boot output and does not prove a reset or a successful command.
- `--command`, `--follow` and programming handoff remain exclusive.
  Do not start a second such command against an active console.
