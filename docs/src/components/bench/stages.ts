export const stages = [
  {
    id: "discover", doc: "openwrt", section: "publish", label: ["Discover", "发现"], screen: "USB FOUND",
    camera: [450, 141, .48],
    marker: { at: [430, 341], pin: [323, 269], label: "USB SERIAL", value: ["Port closed", "串口未打开"] },
    title: ["Find the USB port", "在主机上发现串口"],
    text: [
      "Connect the ESP32-S3 to the router by USB. On the router, find the serial ID without opening the port. Check that LabDock has published it in LuCI.",
      "用 USB 线把 ESP32-S3 接到 OpenWrt 路由器。在路由器上运行发现命令，记下串口 ID，再到 LuCI 确认已发布该接口。此时串口仍然关闭。",
    ],
    command: "labdock discover",
  },
  {
    id: "pair", doc: "host", section: "pair", label: ["Pair", "配对"], screen: "PAIRED",
    camera: [340, 170, .18],
    marker: { at: [270, 138], pin: [330, 78], label: "PAIR / 120 s", value: ["Confirm code", "核对配对码"] },
    title: ["Approve the workstation", "核对配对请求"],
    text: [
      "From the workstation, use the host’s Tailscale IPv4 address. Match the address and code in LuCI within 120 seconds. Approve only a trusted computer. The first paired host becomes the default.",
      "在工作站上输入主机的 Tailscale IPv4 地址。120 秒内在 LuCI 核对来源和配对码，只批准可信的工作站。首次配对成功的主机会成为默认主机。",
    ],
    command: 'labdock pair "$HOST_IP"',
  },
  {
    id: "serial", doc: "serial", section: "join", label: ["Serial", "串口"], screen: "UART RX",
    camera: [215, 205, .49],
    marker: { at: [455, 294], pin: [336, 176], label: "UART / RX", value: ["Watching", "只读观察"] },
    title: ["Join a live console", "加入已有串口会话"],
    text: [
      "A teammate already opened this UART. Find its serial ID in labdock list. Join with --watch to see new logs without claiming input. If the console has closed, this command stops. Press Ctrl+] to leave.",
      "同事已经打开串口。从 labdock list 找到对应的串口 ID，用 --watch 加入，输入权留给同事。如果会话已结束，这条命令不会重开串口。按 Ctrl+] 离开。",
    ],
    command: 'labdock serial "$SERIAL_ID" --watch',
  },
  {
    id: "debug", doc: "debug", section: "snapshot", label: ["Debug", "调试"], screen: "CPU 0 + 1",
    camera: [495, 294, .84],
    marker: { at: [428, 57], pin: [429, 226], label: "CPU 0 + 1", value: ["Snapshot", "寄存器快照"] },
    title: ["Capture both cores", "读取双核快照"],
    text: [
      "With a one-use dual snapshot grant and both cores running, the host briefly halts them, reads their registers and resumes them. Check for a fresh response from the application afterward.",
      "确认双核运行，并取得一次性双核快照授权后，主机会短暂停下两个核心、读取寄存器并恢复运行。随后还需检查应用是否有新的响应。",
    ],
    command: 'labdock debug "$JTAG_ID" --target esp32s3 --once dual-snapshot',
  },
  {
    id: "verify", doc: "firmware", section: "receipt", label: ["Result", "回执"], screen: "JOB STATUS",
    camera: [182, 179, .8],
    marker: { at: [483, 258], pin: [354, 175], label: "JOB / VERIFIED", value: ["Check boot", "另查启动状态"] },
    title: ["Look up a flash task", "断线后查回烧录结果"],
    text: [
      "A separate flash task lost its connection. Query the original host with the task ID and receipt directory. Here the write passed verification. Boot and application health still need independent checks.",
      "另一次烧录中途断线。向原主机查询任务，使用当时的任务 ID 和回执目录。示例中的写入已通过校验，启动和应用状态仍需单独确认。",
    ],
    command: 'labdock --json job "$TASK_ID" --receipts "$RECEIPTS" --wait',
  },
] as const;

export const stageSeconds = 6;
export const duration = stageSeconds * stages.length;
export const stagePosition = (index: number) => (index + .5) * stageSeconds;

export function timestamp(seconds: number) {
  return [Math.floor(seconds / 60), Math.floor(seconds % 60)]
    .map(part => String(part).padStart(2, "0")).join(":");
}

export function frame(seconds: number) {
  const index = Math.min(Math.floor(seconds / stageSeconds), stages.length - 1);
  const progress = seconds / stageSeconds - index;
  // Ease each focus change, then pull back to the same wide view.
  const t = Math.min(1, progress * 4, (1 - progress) * 4);
  const ease = t*t*(3 - 2*t);
  const [x, y, zoom] = stages[index].camera;
  const scale = 1 + zoom * ease;
  const dx = ease * (340 - (1 + zoom) * x);
  const dy = ease * (212 - (1 + zoom) * y);
  return {
    index, progress, ease,
    transform: "translate(" + dx + " " + dy + ") scale(" + scale + ")",
  };
}
