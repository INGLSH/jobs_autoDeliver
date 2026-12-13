#!/usr/bin/env python3
"""
智联招聘独立终端调试脚本（无需重新编译 exe）
通过 ws://127.0.0.1:8765 直接与 Chrome/Edge 扩展（0.2.9）通信，用于快速验证：
  - 智联分栏页自动下滑加载与卡片解析（岗位名 / 公司名 / 薪资 / 地点 / 唯一 zl_id）
  - 左侧点击 div.job-card -> 右侧直接点击 button.job-detail-summary__apply「立即投递」（不跳详情页）
  - 扩展自动热重载（reload_extension）

用法示例：
  python3.13 scripts/test_zhilian_cli.py --takeover
  python3.13 scripts/test_zhilian_cli.py --takeover --collect 30
"""

import argparse
import asyncio
import json
import socket
import sys
import urllib.request
import uuid

try:
    import websockets
except ImportError:
    print("缺少 websockets 依赖，请使用 python3.13 运行。")
    sys.exit(1)

WS_HOST = "127.0.0.1"
WS_PORT = 8765
CONSOLE_PORT = 8766
DEFAULT_ZHILIAN_URL = "https://www.zhaopin.com/sou/jl635/p1?kw=Python"


class ExtensionBridge:
    def __init__(self) -> None:
        self.ws = None
        self.connected_event = asyncio.Event()
        self.pending: dict[str, asyncio.Future] = {}

    async def handler(self, websocket) -> None:
        self.ws = websocket
        self.connected_event.set()
        print("\n[已连接] Chrome/Edge 扩展已接入 ws://127.0.0.1:8765")
        try:
            async for raw in websocket:
                try:
                    msg = json.loads(raw)
                except Exception:
                    continue
                if msg.get("type") in ("ping", "hello"):
                    continue
                req_id = msg.get("id")
                if req_id and req_id in self.pending:
                    fut = self.pending.pop(req_id)
                    if not fut.done():
                        fut.set_result(msg)
        finally:
            if self.ws is websocket:
                self.ws = None
                self.connected_event.clear()
                print("\n[已断开] 扩展连接断开，等待重连...")

    async def call(self, cmd: str, params: dict | None = None, timeout: float = 45.0) -> dict:
        if self.ws is None:
            print("等待扩展连接...")
            await asyncio.wait_for(self.connected_event.wait(), timeout=20.0)

        req_id = uuid.uuid4().hex[:10]
        payload = {"cmd": cmd, "id": req_id}
        if params:
            payload.update(params)

        fut = asyncio.get_running_loop().create_future()
        self.pending[req_id] = fut
        await self.ws.send(json.dumps(payload, ensure_ascii=False))
        try:
            return await asyncio.wait_for(fut, timeout=timeout)
        except asyncio.TimeoutError:
            self.pending.pop(req_id, None)
            return {"ok": False, "error": f"指令 {cmd} 超时（{timeout}s）"}


def port_in_use(port: int) -> bool:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        return s.connect_ex((WS_HOST, port)) == 0


def try_shutdown_running_exe() -> bool:
    if not port_in_use(CONSOLE_PORT):
        return False
    try:
        req = urllib.request.Request(
            f"http://{WS_HOST}:{CONSOLE_PORT}/api/shutdown",
            data=b"{}",
            headers={"Content-Type": "application/json"},
            method="POST",
        )
        with urllib.request.urlopen(req, timeout=3) as resp:
            return resp.status == 200
    except Exception:
        return False


def print_jobs(jobs: list[dict]) -> None:
    if not jobs:
        print("  (0 条岗位)")
        return
    for idx, j in enumerate(jobs, start=1):
        jid = j.get("job_id") or ""
        title = j.get("title") or ""
        company = j.get("company") or "(缺失)"
        salary = j.get("salary") or "-"
        area = j.get("area") or ""
        print(f"  [{idx:02d}] id={jid} | {title} | {salary} | {company} | {area}")


async def run_cli(args: argparse.Namespace) -> None:
    if port_in_use(WS_PORT):
        if args.takeover:
            print("检测到端口 8765 被占用，正在发送优雅退出指令...")
            try_shutdown_running_exe()
            for _ in range(25):
                if not port_in_use(WS_PORT):
                    break
                await asyncio.sleep(0.2)
        if port_in_use(WS_PORT):
            print("端口 8765 仍被占用，请关闭 boss-deliver.exe 或加 --takeover 重试。")
            return

    bridge = ExtensionBridge()
    server = await websockets.serve(bridge.handler, WS_HOST, WS_PORT, max_size=16 * 1024 * 1024)
    print(f"智联招聘终端测试服务已启动: ws://{WS_HOST}:{WS_PORT}")

    try:
        await asyncio.wait_for(bridge.connected_event.wait(), timeout=30.0)
    except asyncio.TimeoutError:
        print("30 秒内未收到扩展连接，退出。")
        server.close()
        await server.wait_closed()
        return

    info = await bridge.call("ext_info", timeout=5.0)
    print(f"扩展版本: {info.get('ext_version')} (ID: {info.get('extension_id')})")

    active_tab_id: int | None = None

    if args.collect:
        url = args.url or DEFAULT_ZHILIAN_URL
        res = await bridge.call("open_tab", {"url": url, "active": True}, timeout=25.0)
        if not res.get("ok"):
            print("打开页面失败:", res)
            server.close()
            await server.wait_closed()
            return
        active_tab_id = res.get("tab_id")
        await asyncio.sleep(2.5)
        res = await bridge.call(
            "collect_jobs",
            {"tab_id": active_tab_id, "platform": "zhilian", "target": args.collect},
            timeout=90.0,
        )
        print(
            f"\n采集完成: ok={res.get('ok')} | ext_version={res.get('ext_version')} | "
            f"count={res.get('count')} | url={res.get('url')}"
        )
        print_jobs(res.get("jobs") or [])
        if args.close_tab and active_tab_id:
            await bridge.call("close_tab", {"tab_id": active_tab_id}, timeout=5.0)
        server.close()
        await server.wait_closed()
        return

    print("\n可用命令:")
    print("  open [url]          打开智联搜索页（默认南京 + Python）")
    print("  collect [数量]      自动下滑采集 N 条智联岗位（默认 30，含岗位名/公司名/薪资/zl_id）")
    print("  apply <job_id>      点击左侧卡片并直接点击右侧「立即投递」（不跳详情页）")
    print("  reload              自动热重载 Chrome/Edge 扩展")
    print("  status              查看扩展版本与标签页列表")
    print("  quit                退出\n")

    loop = asyncio.get_running_loop()
    while True:
        try:
            line = await loop.run_in_executor(None, lambda: input("zhilian> ").strip())
        except (EOFError, KeyboardInterrupt):
            break
        if not line:
            continue
        parts = line.split()
        cmd = parts[0].lower()

        if cmd in ("quit", "exit", "q"):
            break
        elif cmd == "open":
            url = parts[1] if len(parts) > 1 else DEFAULT_ZHILIAN_URL
            res = await bridge.call("open_tab", {"url": url, "active": True}, timeout=25.0)
            if res.get("ok"):
                active_tab_id = res.get("tab_id")
                print(f"已打开标签页 tab_id={active_tab_id}: {url}")
            else:
                print("打开失败:", res)
        elif cmd == "collect":
            target = int(parts[1]) if len(parts) > 1 and parts[1].isdigit() else 30
            params = {"platform": "zhilian", "target": target}
            if active_tab_id:
                params["tab_id"] = active_tab_id
            res = await bridge.call("collect_jobs", params, timeout=90.0)
            print(
                f"采集结果: ok={res.get('ok')} | ext_version={res.get('ext_version')} | "
                f"count={res.get('count')} | error={res.get('error', '')}"
            )
            print_jobs(res.get("jobs") or [])
        elif cmd == "apply":
            if len(parts) < 2:
                print("用法: apply <job_id>")
                continue
            params = {"job_id": parts[1], "title": "", "company": ""}
            if active_tab_id:
                params["tab_id"] = active_tab_id
            res = await bridge.call("apply_zhilian_card", params, timeout=35.0)
            print("投递结果:", json.dumps(res, ensure_ascii=False))
        elif cmd == "reload":
            res = await bridge.call("reload_extension", timeout=5.0)
            print("热重载指令:", res)
            await asyncio.sleep(2.5)
            info = await bridge.call("ext_info", timeout=10.0)
            print("重连后扩展状态:", info)
        elif cmd == "status":
            info = await bridge.call("ext_info", timeout=5.0)
            tabs = await bridge.call("tabs", timeout=5.0)
            print("扩展信息:", info)
            for t in (tabs.get("tabs") or []):
                mark = "*" if t.get("active") else " "
                print(f"  {mark} tab_id={t.get('id')} | {t.get('title', '')[:30]} | {t.get('url', '')[:80]}")
        else:
            print(f"未知命令: {cmd}（支持 open / collect / apply / reload / status / quit）")

    server.close()
    await server.wait_closed()


def main() -> None:
    parser = argparse.ArgumentParser(description="智联招聘独立终端解析与采集测试工具")
    parser.add_argument("--takeover", action="store_true", help="若 8765 被占用，自动关闭 boss-deliver.exe")
    parser.add_argument("--collect", type=int, default=0, help="非交互模式：打开智联并下滑采集 N 条后退出")
    parser.add_argument("--url", type=str, default="", help="配合 --collect 使用：自定义智联搜索 URL")
    parser.add_argument("--close-tab", action="store_true", help="非交互采集结束后关闭新建标签页")
    args = parser.parse_args()
    asyncio.run(run_cli(args))


if __name__ == "__main__":
    main()
