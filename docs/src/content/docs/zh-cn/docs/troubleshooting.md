---
title: 排查远程实验台故障
description: 从配对、设备发布、端口占用和命令回复定位问题，避免重复执行结果不明的操作。
---

如果烧录、复位或命令有可能已经执行，先保留标识和原始输出。在确认上一次结果前，不要重复可能改变设备的操作。

## 配对超时或身份验证失败 {#pairing}

1. 在主机上检查监听地址。直接运行 `labdock serve` 只监听回环地址。远程配对需要设备主机的 Tailscale IPv4 和正确端口。
2. 在[配对时限](../host/#pair)内，在主机或 LuCI 核对请求。未获批准或配对码过期时，工作站无法完成新配对。
3. 在工作站上对照 `labdock hosts` 和预期端点。主机配置名相近时，在子命令前显式指定 `--profile`。

<figure class="screenshot">
  <a href="../../../screenshots/luci-overview.webp" title="查看原图">
    <picture>
      <source media="(max-width: 36rem)" srcset="../../../screenshots/luci-overview-mobile.webp" width="852" height="636">
      <img src="../../../screenshots/luci-overview.webp" width="2012" height="614" loading="lazy" alt="LuCI 概览显示服务正在运行，并列出监听地址、实例 ID 和 5 个已发布接口。">
    </picture>
  </a>
  <figcaption>LuCI 概览（英文译图）。将 Endpoint 中的地址和端口与工作站的主机配置逐项核对。图中地址仅为示例。</figcaption>
</figure>

如果请求能到达主机，但配对或后续身份验证失败，先比较两端的 `labdock --version`。源码构建还要核对提交，因为不同提交可能使用同一版本号。客户端与主机必须使用相同的签名域 `labdock/v1`。确认实际运行的服务已加载匹配的程序，并检查双方使用的[状态目录](../cli/#files)。

## 接口缺失或繁忙 {#inventory}

| 现象 | 检查方法 |
| --- | --- |
| 本机 `discover` 看不到串口 | 检查主机侧的线缆、USB 驱动和串口设备节点。 |
| 本机能发现，远端 `list` 看不到 | 核对主机配置、手动选择范围和[已暂停设备组](../dashboard/#manage)。 |
| 只有 `usb_functions` 里有 JTAG | 检查[探针发布情况和授权](../grants/#load)。 |
| 显示 `busy` 却没有输入者 | 检查 `operation` 和 `console`。获准后可[加入已有会话](../serial/#join)。正在运行的桥接或任务由原操作者处理。 |
| `identity_changed` 或 `stale` | 重新核对[实物和服务实例](../hardware/#identity)，停止使用旧选择。 |

## 串口命令没有明确回复 {#reply}

遇到 `application_timeout` 时，读取运行记录，检查完整回显、回复正文、提示符空格和波特率。`unattributed` 可能表示收到额外字节。`delivery_unknown` 表示设备可能已经执行命令。请勿自动重发。详见[回复匹配](../exchange/#reply)。

## 烧录进度停止更新 {#flash}

客户端超时后，主机任务仍可能继续。先用[原始回执查询](../recovery/#query)。如果还有未解决的预留，保留主机日志。重启服务、换授权或改用串口桥都无法确认上一次写入的结果。
