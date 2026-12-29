---
title: 使用 LabDock Agent Skill
description: 安装随 CLI 提供的 Skill，指定助手可用的主机和操作，检查本地运行记录。
---

## 安装随附的 Skill {#install}

[安装 CLI](../start/#channels) 后，在工作站上使用运行助手的账户执行下列命令。

```sh
labdock skill install
```

这会将当前程序内置的[操作指南](https://github.com/chihosin/labdock/blob/main/.agents/skills/labdock/SKILL.md)复制到 `~/.agents/skills/labdock`。在兼容客户端中新开会话。升级 LabDock 后再次运行安装命令即可刷新。有本地修改时程序会阻止覆盖或删除。`labdock skill uninstall` 可单独移除 Skill。

在对话中用 `$labdock` 调用 Skill。首次连接远程设备前，请先在同一账户下[配对工作站](../host/#pair)。

## 指定一项任务 {#observe}

助手使用工作站现有的凭据。请指定获准的主机配置、确切接口、允许的动作、时限和停止条件。使用以下请求时，替换 `lab` 和 `SERIAL_ID`。

> `$labdock` 在 lab 配置下，只旁观 SERIAL_ID 已有的控制台 30 秒。汇总新出现的错误，返回运行 ID。输入权留给我。不要打开空闲端口。会话变化或数据中断时停止。

使用 [`--watch`](../serial/#join) 加入已有会话，用[限时采集](../exchange/#capture)限定时长。提示词和报告里不要放凭据、原始设备输出或私有固件。[示例请求](../../#prompts)还包括离线核对镜像和查询回执。

## 沿用已核对的选择 {#selection}

操作者已经选好设备时，保留成功选择时的 `run`。需要新核对时，从[已发布清单](../hardware/#identity)取得确切接口 ID。

```sh
labdock --profile lab --json --summary list "$SERIAL_ID"
```

检查 `online`、`fresh`、`strong_identity`、`capabilities`、`busy` 和 `pending`。查询成功时设备仍可能被占用。将返回的 `run` 记为 `RUN_ID`，可以先检查能否加入所选控制台，无需打开端口。

```sh
labdock --profile lab --json --summary --selection "$RUN_ID" serial "$SERIAL_ID" --watch --check
```

端点、服务实例、接口身份或控制台会话发生变化时，原选择会失效。预检成功也不会独占端口。

## 查看本地运行记录 {#records}

```sh
labdock run "$RUN_ID"
```

读取 `status`、`stage`、`error` 和 `delivery`。只在私密环境使用 `--full`。运行记录保存在工作站当前账户下。调查烧录结果时要使用原[任务 ID 和回执](../recovery/#query)。本地摘要无法说明客户端断线后发生了什么。
