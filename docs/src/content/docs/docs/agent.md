---
title: Use the LabDock Agent Skill
description: Install the bundled instructions, constrain a task to a paired profile and inspect local evidence.
---

## Install the bundled Skill {#install}

After [installing the CLI](../start/#channels), run this on the workstation under the account your agent uses.

```sh
labdock skill install
```

This copies [the instructions embedded in your CLI](https://github.com/chihosin/labdock/blob/main/.agents/skills/labdock/SKILL.md) to `~/.agents/skills/labdock`. Start a new session in a compatible client. Repeat the command after upgrading LabDock. Local changes block replacement or removal. `labdock skill uninstall` removes the Skill independently of the CLI.

Invoke the Skill with `$labdock` in chat. Before accessing remote hardware, [pair the workstation](../host/#pair) under the same account.

## Give the agent one task {#observe}

The agent uses the workstation's credentials. Specify the approved profile, exact interface, allowed action, time limit and stop conditions. For example, replace `lab` and `SERIAL_ID` in this request.

> `$labdock` On profile lab, watch the existing console for SERIAL_ID for 30 seconds. Summarize new errors and report the run ID. Leave input with me. Do not open an idle port. Stop if the session changes or the stream has a gap.

Use [`--watch`](../serial/#join) for an existing session and [bounded capture](../exchange/#capture) for a time limit. Keep prompts and reports free of credentials, raw device output and private firmware. See [example requests](../../#prompts) for offline image review and recovery.

## Pin an earlier selection {#selection}

When the operator already selected a device, keep the successful selection's `run`. For a new check, use the exact interface from the [published inventory](../hardware/#identity).

```sh
labdock --profile lab --json --summary list "$SERIAL_ID"
```

Check `online`, `fresh`, `strong_identity`, `capabilities`, `busy` and `pending`. A successful lookup can still describe a busy device. To check whether you can join the selected console without opening it, set `RUN_ID` to the returned `run`.

```sh
labdock --profile lab --json --summary --selection "$RUN_ID" serial "$SERIAL_ID" --watch --check
```

A changed endpoint, instance, interface identity or console session invalidates the selection. If a check succeeds, it still leaves the port available to others.

## Inspect a saved run {#records}

```sh
labdock run "$RUN_ID"
```

Read `status`, `stage`, `error` and `delivery`. Add `--full` only in private. The record belongs to the workstation account. To investigate programming, use the original [task ID and receipt](../recovery/#query). A local summary cannot tell you what happened after the client disconnected.
