export const repository = "https://github.com/chihosin/labdock";

const dashboard = ["dashboard", "Manage devices", "管理设备与客户端"];
const serial = ["serial", "Share a console", "共享串口控制台"];
const debug = ["debug", "Debug with JTAG or GDB", "JTAG 与 GDB 调试"];
const firmware = ["firmware", "Program firmware", "烧录与校验固件"];

const exchange = ["exchange", "Check replies and logs", "核对回复与采集日志"];
const recovery = ["recovery", "Recover a flash result", "找回烧录结果"];

export const workflows = [serial, debug, firmware, dashboard];
export const taskMenu = [serial, exchange, debug, firmware, recovery, dashboard];
export const groups = [
  ["Get started", "开始使用", [
    ["index", "How LabDock works", "LabDock 工作原理"],
    ["start", "Install and try locally", "安装与本机试用"],
  ]],
  ["Connect a bench", "连接实验台", [
    ["host", "Host and pair", "托管与配对"],
    ["openwrt", "OpenWrt and LuCI", "OpenWrt 与 LuCI"],
    dashboard,
    ["hardware", "Identify the board", "辨认开发板与接口"],
  ]],
  ["Serial", "串口通信", [
    serial, exchange,
    ["bridge", "Serial bridges and reset", "串口桥接与复位"],
  ]],
  ["Debug and program", "调试与烧录", [
    ["grants", "Hardware grants", "硬件操作授权"],
    debug, firmware, recovery,
  ]],
  ["Automation and reference", "自动化与参考", [
    ["agent", "Agent Skill", "使用 Agent Skill"],
    ["cli", "CLI reference", "命令行参考"],
    ["troubleshooting", "Troubleshooting", "故障排查"],
  ]],
];
export const pages = groups.flatMap(([, , entries]) => entries);
