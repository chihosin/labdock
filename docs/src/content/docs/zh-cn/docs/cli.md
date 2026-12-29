---
title: 命令行参考
description: 查找 LabDock 子命令、选项位置、JSON 输出格式和本地状态目录。
---

## 主机选择与参数顺序 {#endpoint}

```text
labdock [GLOBAL OPTIONS] COMMAND [ARGUMENTS] [OPTIONS]
```

全局选项包括 `--profile`、`--endpoint`、`--controller`、`--json`、`--summary`、`--selection` 和 `--timeout-ms`，写在子命令前。`--baudrate`、`--wait` 等子命令选项写在子命令后。

显式 `--endpoint` 优先于配置中的地址。也可以用 `--profile` 指定配置名或配置文件。远程命令未指定地址时，会尝试使用默认配对主机。`--controller` 是连接标识，不授予权限。

```sh
labdock hosts
labdock --profile lab --json list
labdock --profile lab --json dashboard --once
```

## 命令索引 {#commands}

| 命令 | 用途 |
| --- | --- |
| `discover`、`serve` | 查看本机 USB，[启动主机](../host/#host)。 |
| `pair`、`hosts`、`use`、`unpair` | 发起配对并[管理本地配置](../host/#profile)。 |
| `clients`、`dashboard`、`list` | 管理[客户端和任务](../dashboard/)，读取[已发布接口](../hardware/)。 |
| `serial`、`capture` | 使用[共享串口](../serial/)，核对[回复或后台采集](../exchange/)。 |
| `bridge serial`、`bridge debug` | 为本地工具提供[串口桥](../bridge/)或 [GDB 连接](../debug/#gdb)。 |
| `debug` | 执行获准的[原生调试操作](../debug/)。 |
| `image`、`flash` | 离线生成计划，[预检并提交烧录](../firmware/)。 |
| `job`、`jobs` | [查询原任务](../recovery/)或批量等待已有任务。 |
| `capabilities`、`run` | 查看客户端能力或[读取本地运行记录](../agent/#records)。 |
| `skill` | 安装或移除 [Agent Skill](../agent/#install)。 |
| `update`、`uninstall` | 检查版本、安装发布包或卸载受管程序。 |
| `lab` | 在准备好的环境中执行特定目标的实验测试，可能操作实物硬件。 |

## 事件和摘要 {#output}

`--json` 选择结构化输出，串口会话可能连续输出多个事件。`--json --summary` 对 `list`、`serial`、`image`、`flash`、`job`、`jobs` 和 `debug` 支持的操作输出单个结果。交互会话使用完整客户端。

| 字段或选项 | 含义 |
| --- | --- |
| `run` | 本地记录 ID，使用 `labdock run` 离线读取。 |
| `task_id` | 主机烧录任务 ID，保留原始端点和回执。 |
| `status`、`error` | 本次调用的结果。退出码非零时仍要查看具体操作的字段。 |
| `--selection RUN` | 复核先前成功运行时绑定的目标，需配合 `--summary`。 |
| `--timeout-ms N` | 摘要模式的客户端时限，1 至 86400000 毫秒。超时不会取消已接受的烧录。 |

## 本地文件 {#files}

默认状态目录为 `$XDG_STATE_HOME/meshbus-labdock` 或 `~/.local/state/meshbus-labdock`。工作站在此保存 `hosts.json`、`runs-v1/` 和 `receipts/`。设备主机有自己的状态目录。不要公开凭据、串口记录和回执。

## 核对已安装的客户端 {#help}

```sh
labdock --version
labdock capabilities
labdock --help
labdock serial --help
labdock flash --help
labdock update --help
```

`capabilities` 只描述本机程序。远端支持情况以主机清单为准。本地更新器默认跟随[已安装版本的渠道](../start/#channels)。有可用发布包时，`labdock update --check --json` 会报告 `current`、`target`、`channel` 和 `available`，不会执行安装。指定渠道的 `--channel` 和指定精确版本的 `--version` 互斥。显式选择可能指向更早的版本。

变更版本前请查阅[安装与回滚](https://github.com/chihosin/labdock/blob/main/packaging/README.md)。
