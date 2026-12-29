---
title: 核对串口回复与采集日志
description: 匹配完整的设备命令回复，按序执行多条命令，或在后台限时采集日志。
---

人工输入时用[共享控制台](../serial/)。脚本需要判断结果时，使用 `--json --summary`。以下示例假设默认主机正确，且已从[设备清单](../hardware/#identity)取得获准使用的 `SERIAL_ID`。

## 核对一次回复 {#reply}

命令收发要独占空闲串口。开串口可能使开发板复位。先与固件负责人确认波特率、命令回显、回复正文和提示符。以下示例假设设备先回显 `version`，下一行只输出 `1.0`，最后显示 `shell> `，末尾有一个空格。

```sh
labdock --json --summary --timeout-ms 10000 serial "$SERIAL_ID" --strong-id --baudrate 115200 --command version --expect 1.0 --fail ERROR --end 'shell> '
```

`--strong-id` 要求使用清单中最新、具有强身份的完整 ID，不能用别名。命令里不要写行尾符，CLI 会追加一个 LF。`ack` 确认主机完成写入。客户端还会核对回显、**完整**正文和提示符。额外的日志行可能导致无法判断回复归属。

成功时应看到 `status` 为 `succeeded`、`completed` 为 `1`、`cleanup` 为 `closed`。对于 `count=42` 这样的单行回复，把 `--expect 1.0` 换成 `--expect-uint count`，并改用对应查询命令。成功后从 `value` 读取数值。

## 按顺序执行命令 {#steps}

使用审核过的 JSON 文件，大小不超过 64 KiB。每次可执行 1 至 64 步，从 1 起连续编号。每条 `send` 必须不同，单步超时为 1 至 300000 毫秒。下面仍以同一个设备命令行为例。

```json
[
	{"seq":1,"send":"version","expect":"1.0","fail":"ERROR","end":"shell> ","timeout_ms":2000},
	{"seq":2,"send":"status","expect":"idle","fail":"ERROR","end":"shell> ","timeout_ms":2000}
]
```

把 `STEPS` 设为文件路径。命令收发不与 `--duration` 或 `--log` 混用。运行记录已在本机私有目录中保留收到的字节。

```sh
labdock --json --summary serial "$SERIAL_ID" --strong-id --steps "$STEPS"
```

失败时检查 `step`、`completed`、`delivery` 和 `error`。送达状态不明或缺少回复时停止，查阅[本地运行记录](../agent/#records)后再判断哪些步骤尚未完成。

## 后台限时采集 {#capture}

要旁观**已有**共享控制台 30 秒，使用 `--watch`。会话不存在时采集会失败。明确允许打开串口时，才可以改用 `--monitor` 新开会话。

```sh
labdock --json --summary serial "$SERIAL_ID" --watch --duration 30 --background
```

将 `registered` 响应中的 `run` 保存为 `RUN_ID`。注册成功只表示采集进程已启动。可等待指定文本出现，最长等 5 秒，或读取前 1024 字节的 Base64 数据。

```sh
labdock capture "$RUN_ID" --until ERROR --wait-ms 5000
labdock capture "$RUN_ID" --limit 1024
```

用 `matched` 判断是否找到文本。下次读取时将返回的 `cursor` 传给 `--cursor`。出现 `gap` 表示流已中断，不要拼接中断前后的字节。需要提前结束自己的采集时，执行下面的命令。如果 `pending` 为真，再次查看 `state`。

```sh
labdock capture "$RUN_ID" --stop --wait-ms 5000
```
