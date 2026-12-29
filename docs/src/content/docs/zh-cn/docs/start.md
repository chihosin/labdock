---
title: 无需开发板，在本机试用 LabDock
description: 在 Linux 或 macOS 上构建 CLI，通过回环地址向模拟串口发送 ping，并核对回显。
---

在同一台电脑上打开两个终端。第一个运行模拟设备主机，第二个发送 `ping` 并检查返回的字节。全程无需连接 Tailscale。

## 安装预编译版本 {#channels}

在 macOS 和 Linux 上以普通用户身份安装。第一条命令需要已有公开的稳定版。如果还没有稳定版，可选用下方的 Main 或[从源码构建](#build)。

```sh
curl -fsSL https://labdock.chihosin.ink/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
labdock --version
```

如果要体验开发版，可用下列命令安装已发布的 Main 构建。Main 跟随主分支通过验证的构建，Nightly 计划在每天北京时间 02:23 构建。

```sh
curl -fsSL https://labdock.chihosin.ink/install.sh | sh -s -- --channel main
```

在两个终端中都把 `~/.local/bin` 放在 `PATH` 最前面。确认 `labdock --version` 可用后，[启动模拟主机](#fixture)。以后用 `labdock update` 跟随当前渠道。可用 `labdock update --channel nightly --check` 预览切换结果。只有确定要切换时，才执行 `labdock update --channel nightly` 或 `labdock update --channel stable`。手动切换可能安装较旧的版本。

## 在 Linux 或 macOS 上构建 {#build}

如果两个终端都能运行 `labdock --version`，可直接[启动模拟主机](#fixture)。否则先准备 Git、Python 3 和包含 Cargo 的 Rust 1.100.1，再用普通用户执行以下命令。

```sh
git clone https://github.com/chihosin/labdock.git
cd labdock
python3 packaging/probes.py
cargo build --release --locked
```

临时试用时，在**两个终端**里分别进入仓库根目录，各执行一次下面的命令。修改后的 `PATH` 仅在当前终端生效。

```sh
export PATH="$PWD/target/release:$PATH"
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

## 安装到当前用户目录 {#install}

要长期使用本次构建，请从仓库根目录运行安装脚本。它会把 `~/.local/bin/labdock` 链接到受管版本。将这个目录放到命令搜索路径最前面。

```sh
sh install.sh
export PATH="$HOME/.local/bin:$PATH"
labdock --version
```

更新源码后，在重新构建前再次运行 `python3 packaging/probes.py`。使用预编译包时，选择与[已发布版本](https://github.com/chihosin/labdock/releases)配套的安装器。离线构建和回滚见[安装指南](https://github.com/chihosin/labdock/blob/main/packaging/README.md)。

接下来可以[配对设备主机](../host/)，或[观看浏览器演示](../../demo/)。
