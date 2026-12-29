---
title: 授权一次硬件操作
description: 将硬件授权绑定到实际串口身份，区分探针操作和烧录操作。
---

本页供设备主机管理员使用。配对允许工作站使用已发布设备和管理功能。实机调试和烧录还要由主机核对具体操作的授权。签发前先确认操作者、开发板、动作、操作时段和恢复方式。

## 绑定开发板 {#binding}

1. 在主机上运行 `labdock discover`，将[串口接口](../hardware/#identity)与实物对应，单独核对芯片型号及当前固件。
2. 用串口的完整 `id` 作键，从同一条发现记录读取 `serial_sha256`。缺少此摘要或强身份时停止。
3. 为每个操作生成全新、非零的 UUID。授权文件中每块选定的板对应一个动作。保留原有状态和未完成记录。

下面是 ESP32-S3 单次双核快照的模板。使用前替换所有占位符。该操作要求两个核心都在运行，并会短暂停下它们。

```json
{
	"SERIAL_ID": {
		"grant": "FRESH_UUID",
		"serial_sha256": "LOCAL_DISCOVERY_DIGEST",
		"action": {"type": "s3_dual_snapshot"}
	}
}
```

## 在主机加载授权 {#load}

使用服务账户原有的私有状态目录，权限为 `0700`。在其中保存普通文件 `grants.json`，权限为 `0600`。目录和文件都必须属于服务账户。保留原配置副本。

桌面主机空闲并停止服务后，在已批准的[启动命令](../host/#host)中加入 `--state-dir "$STATE" --grants "$STATE/grants.json"`，保留原监听地址和发布范围。[OpenWrt](../openwrt/#service) 在服务启动时读取此文件。请在获准重启的时段应用更改。

工作站重新运行 `labdock --json list`。对于上面的模板，应在同组找到目标为 `esp32s3`、能力为 `dual-snapshot` 的探针。[执行快照](../debug/#snapshot)时使用这个探针 ID。

## 烧录需要单独授权 {#program}

按[实机镜像要求](https://github.com/chihosin/labdock/blob/main/engineering/protocol/physical.md#physical-firmware-inputs)核对目标、地址范围、原内容和新摘要。桌面主机还需通过 `--staging-dir "$SCRATCH"` 指定已存在的私有上传暂存目录。暂存目录和状态目录必须相互独立，不能嵌套。

在串口行检查 `program_grant`，写入前[预检计划](../firmware/#check)。主机若有未解决的预留，先[核查早前的结果](../recovery/)。更换授权无法解决未确认的操作。
