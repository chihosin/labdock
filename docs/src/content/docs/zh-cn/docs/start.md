---
title: 安装 LabDock 并在本机试用
description: 在 macOS 或 Linux 上用官网脚本安装 LabDock，再用两个终端启动模拟主机并核对串口回显。
---

用一台电脑就能测试客户端和主机，无需开发板或 Tailscale。若两个终端都能运行 `labdock --version`，可直接[启动模拟主机](#fixture)。路由器请看 [OpenWrt 安装指南](../openwrt/#prepare)。

## 在 macOS 或 Linux 上安装 {#channels}

官网脚本从 [GitHub Releases](https://github.com/chihosin/labdock/releases) 获取最新稳定版。以普通用户身份在终端中执行以下命令。

```sh
curl -fsSL https://labdock.chihosin.ink/install.sh | sh
```

脚本自动识别系统和处理器架构（arm64 或 x86_64），校验下载文件，再把 `~/.local/bin/labdock` 链接到 `~/.local/share/labdock/current/labdock`。如果看到 `no stable release available`，请先确认是否已有公开的稳定版。

## 核对安装结果 {#install}

打开两个终端，分别运行以下命令。安装脚本保留现有的 Shell 配置，下面的 `export` 仅在当前终端生效。

```sh
export PATH="$HOME/.local/bin:$PATH"
labdock --version
```

## 终端一 · 启动模拟主机 {#fixture}

```sh
labdock serve --fixture-only --bind 127.0.0.1:0 --no-tui
```

保持进程运行。在 `ready` 事件里确认 `fixture_only` 为 `true`，记下 `endpoint` 的值。端口号 `0` 让系统分配空闲端口，每次启动都可能不同。

## 终端二 · 发送 ping {#ping}

把 `REPLACE` 换成刚才看到的端口号。确认清单中 `fixture_only` 为 `true`，并且能找到 `serial-00`。任一条件不满足就停止。

```sh
export ADDR=127.0.0.1:REPLACE
labdock --endpoint "$ADDR" --json list
```

```sh
labdock --endpoint "$ADDR" --json serial serial-00 --command ping --duration 1
```

在输出中找到以下事件。

```jsonl
{"event":"state","settings":{"baudrate":115200},"state":"connected","v":1}
{"event":"ack","id":"command","v":1}
{"data":"cGluZwo=","event":"data","v":1}
```

`ack` 表示主机已完成写入。回显在 `data` 事件中，Base64 字符串 `cGluZwo=` 解码后是 `ping` 和一个换行字节 LF。LabDock 会给 `--command` 自动追加这个字节。换成真实开发板后，还要按应用协议[核对回复](../exchange/#reply)。

在终端一按 **Ctrl+C** 停止服务。

## 更新或卸载 {#update}

使用 `labdock update --check` 检查更新，确认后运行 `labdock update`。默认跟随当前渠道。Main 和 Nightly 需要各自已发布的构建及渠道索引。正在运行的桌面主机需要等任务结束后重启，才会使用新程序。

`labdock uninstall` 会移除受管的 CLI，保留配对信息和回执。[Agent Skill](../agent/#install) 可单独安装和卸载。

## 从源码构建（可选） {#build}

需要在本地修改或验证代码时，准备 Git、Python 3.11 或更高版本，以及包含 Cargo 的 Rust 1.100.1。

```sh
git clone https://github.com/chihosin/labdock.git
cd labdock
python3 packaging/probes.py
cargo build --release --locked
sh install.sh
```

仓库根目录的 `install.sh` 安装刚构建的 `target/release/labdock`。更新源码后，重新应用补丁、编译并安装，再[核对版本](#install)。
