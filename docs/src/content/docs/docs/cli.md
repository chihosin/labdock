---
title: CLI reference
description: Look up LabDock commands, option placement, JSON output and local state directories.
---

## Host selection and option order {#endpoint}

```text
labdock [GLOBAL OPTIONS] COMMAND [ARGUMENTS] [OPTIONS]
```

Global options include `--profile`, `--endpoint`, `--controller`, `--json`, `--summary`, `--selection` and `--timeout-ms`. Put these before the command. Command options such as `--baudrate` or `--wait` follow the command.

An explicit `--endpoint` overrides the profile address. Otherwise a named profile or profile file can supply the address. A remote command without either uses the default paired host when available. `--controller` labels a connection. It grants no permissions.

```sh
labdock hosts
labdock --profile lab --json list
labdock --profile lab --json dashboard --once
```

## Command index {#commands}

| Commands | Purpose |
| --- | --- |
| `discover`, `serve` | Inspect local USB and [run a host](../host/#host). |
| `pair`, `hosts`, `use`, `unpair` | Request approval and [manage local profiles](../host/#profile). |
| `clients`, `dashboard`, `list` | Review [clients and tasks](../dashboard/) or read [published interfaces](../hardware/). |
| `serial`, `capture` | Use a [shared console](../serial/), check [replies or recordings](../exchange/). |
| `bridge serial`, `bridge debug` | Expose a [serial connection](../bridge/) or a [GDB endpoint](../debug/#gdb) locally. |
| `debug` | Run an authorized [native debug operation](../debug/). |
| `image`, `flash` | Prepare a plan offline, [check it and submit a write](../firmware/). |
| `job`, `jobs` | [Recover an existing task](../recovery/) or wait for a batch. |
| `capabilities`, `run` | Inspect local client support or [read a saved run](../agent/#records). |
| `skill` | Install or remove the [Agent Skill](../agent/#install). |
| `update`, `uninstall` | Check or install a release, or remove a managed installation. |
| `lab` | Run target-specific lab tests in a prepared environment. These can operate hardware. |

## Events and summaries {#output}

`--json` selects structured output. A serial session can emit multiple events. `--json --summary` reports one result for supported operations on `list`, `serial`, `image`, `flash`, `job`, `jobs` and `debug`. Interactive sessions use the full client.

| Field or flag | Meaning |
| --- | --- |
| `run` | Local record ID. Use `labdock run` to read it offline. |
| `task_id` | Host programming task. Keep its receipt and original endpoint. |
| `status`, `error` | Outcome of this invocation. Inspect operation-specific fields even on nonzero exit. |
| `--selection RUN` | Recheck the binding from a prior successful run. Requires `--summary`. |
| `--timeout-ms N` | Client deadline for summary mode, 1 to 86400000 ms. A timeout cannot cancel an accepted write. |

## Local files {#files}

The desktop default is `~/.local/state/labdock`. An absolute `XDG_STATE_HOME` changes the default to `$XDG_STATE_HOME/labdock`. Check which account runs the program before looking for these files.

| Location | Contents |
| --- | --- |
| Workstation state | `hosts.json` holds host profiles, `runs-v1/` holds local runs and `receipts/` holds task receipts. |
| Host state | `clients.json` stores paired clients. A remote desktop host defaults to the `host/` subdirectory unless you set `serve --state-dir`. The [OpenWrt service](../openwrt/#service) uses `/etc/labdock/state`. |
| `~/.agents/skills/labdock/` | The account’s installed [Agent Skill](../agent/#install). |

Keep credentials, transcripts and receipts private.

## Check the installed client {#help}

```sh
labdock --version
labdock capabilities
labdock --help
labdock serial --help
labdock flash --help
labdock update --help
```

`capabilities` describes the local binary. Use the host inventory to check remote support. For a source install, [rebuild locally](../start/#build). Published builds follow the [installed channel](../start/#update). When a published build is available, `labdock update --check --json` reports `current`, `target`, `channel` and `available` without running the installer. Select a channel with `--channel` or an exact release with `--version`. These selectors are mutually exclusive. An explicit selection can choose an older build.

See [installation and rollback](https://github.com/chihosin/labdock/blob/main/packaging/README.md) before changing versions.
