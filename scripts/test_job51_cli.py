#!/usr/bin/env python3
"""
51job 独立终端调试脚本（无需重新编译 exe）
直接通过 ws://127.0.0.1:8765 与 Chrome/Edge 扩展通信，用于快速验证：
  - 51job 搜索页卡片解析（span.jname / span.sal / span.cname / sensorsdata.jobId）
  - 底部动态分页点击（ul > li.number，不下滑）
  - 卡片直投按钮（button.btn.apply）
  - 扩展热重载（reload_extension）

用法示例：
  python3.13 scripts/test_job51_cli.py
  python3.13 scripts/test_job51_cli.py --takeover
  python3.13 scripts/test_job51_cli.py --takeover --collect 35 --url "https://we.51job.com/pc/search?jobArea=020000&keyword=AI%E5%BA%94%E7%94%A8%E5%BC%80%E5%8F%91&searchType=2"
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
    print("缺少 websockets 依赖，请使用 python3.13 运行（或执行 python3.13 -m pip install websockets）。")
    sys.exit(1)

WS_HOST = "127.0.0.1"
WS_PORT = 8765
CONSOLE_PORT = 8766
DEFAULT_51JOB_URL = (
    "https://we.51job.com/pc/search?jobArea=020000&keyword=AI%E5%BA%94%E7%94%A8%E5%BC%80%E5%8F%91&searchType=2"
)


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

    async def call(self, cmd: str, params: dict | None = None, timeout: float = 40.0) -> dict:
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
        page = j.get("page") or ""
        title = j.get("title") or ""
        company = j.get("company") or ""
        salary = j.get("salary") or "-"
        area = j.get("area") or ""
        print(f"  [{idx:02d}] P{page} | id={jid} | {title} | {salary} | {company} | {area}")


async def run_cli(args: argparse.Namespace) -> None:
    if port_in_use(WS_PORT):
        if args.takeover:
            print("检测到端口 8765 已被 boss-deliver.exe 占用，正在发送优雅退出指令...")
            try_shutdown_running_exe()
            for _ in range(25):
                if not port_in_use(WS_PORT):
                    break
                await asyncio.sleep(0.2)
        if port_in_use(WS_PORT):
            print("端口 8765 仍被占用，请先关闭正在运行的 boss-deliver.exe，或加上 --takeover 参数重试。")
            return

    bridge = ExtensionBridge()
    server = await websockets.serve(bridge.handler, WS_HOST, WS_PORT, max_size=16 * 1024 * 1024)
    print(f"51job 终端测试服务已启动: ws://{WS_HOST}:{WS_PORT}")
    print("等待浏览器扩展自动重连（通常 1~3 秒；若超过 5 秒未连上，请在扩展管理页刷新一次扩展）...")

    try:
        await asyncio.wait_for(bridge.connected_event.wait(), timeout=60.0)
    except asyncio.TimeoutError:
        print("60 秒内未收到扩展连接，退出。")
        server.close()
        await server.wait_closed()
        return

    # 校验扩展版本
    info = await bridge.call("ext_info", timeout=5.0)
    if info.get("ok"):
        print(f"扩展版本: {info.get('ext_version')} (ID: {info.get('extension_id')})")
    else:
        print(f"[警告] 当前连接的扩展版本较旧（ext_info 返回: {info.get('error')}），请在 chrome://extensions 刷新扩展。")

    active_tab_id: int | None = None

    # 非交互单次采集模式
    if args.collect:
        if args.url:
            res = await bridge.call("open_tab", {"url": args.url, "active": True}, timeout=25.0)
            if not res.get("ok"):
                print("打开页面失败:", res)
                server.close()
                await server.wait_closed()
                return
            active_tab_id = res.get("tab_id")
            await asyncio.sleep(2.0)
        res = await bridge.call(
            "collect_jobs",
            {"tab_id": active_tab_id, "platform": "job51", "target": args.collect},
            timeout=90.0,
        )
        print(
            f"\n采集完成: ok={res.get('ok')} | ext_version={res.get('ext_version')} | "
            f"count={res.get('count')} | current_page={res.get('current_page')}"
        )
        print_jobs(res.get("jobs") or [])
        server.close()
        await server.wait_closed()
        return

    print("\n可用命令:")
    print("  open [url]          打开 51job 搜索页（默认上海+AI应用开发）")
    print("  collect [数量]      从当前 51job 页面点击分页采集 N 个岗位（默认 35，不下滑）")
    print("  page <页码>         点击底部 <li class='number'>页码</li> 切页并打印当页卡片")
    print("  apply <job_id>      点击当前搜索页中指定 job_id 卡片的「投递」按钮")
    print("  reload              自动热重载 Chrome/Edge 扩展（无需手动去扩展页点刷新）")
    print("  status              查看扩展版本与标签页列表")
    print("  quit                退出\n")

    loop = asyncio.get_running_loop()
    while True:
        try:
            line = await loop.run_in_executor(None, lambda: input("51job> ").strip())
        except (EOFError, KeyboardInterrupt):
            break
        if not line:
            continue
        parts = line.split()
        cmd = parts[0].lower()

        if cmd in ("quit", "exit", "q"):
            break
        elif cmd == "open":
            url = parts[1] if len(parts) > 1 else DEFAULT_51JOB_URL
            res = await bridge.call("open_tab", {"url": url, "active": True}, timeout=25.0)
            if res.get("ok"):
                active_tab_id = res.get("tab_id")
                print(f"已打开标签页 tab_id={active_tab_id}: {url}")
            else:
                print("打开失败:", res)
        elif cmd == "collect":
            target = int(parts[1]) if len(parts) > 1 and parts[1].isdigit() else 35
            params = {"platform": "job51", "target": target}
            if active_tab_id:
                params["tab_id"] = active_tab_id
            res = await bridge.call("collect_jobs", params, timeout=90.0)
            print(
                f"采集结果: ok={res.get('ok')} | ext_version={res.get('ext_version')} | "
                f"count={res.get('count')} | current_page={res.get('current_page')} | error={res.get('error', '')}"
            )
            print_jobs(res.get("jobs") or [])
        elif cmd == "page":
            page_num = int(parts[1]) if len(parts) > 1 and parts[1].isdigit() else 1
            params = {"page": page_num}
            if active_tab_id:
                params["tab_id"] = active_tab_id
            res = await bridge.call("job51_page", params, timeout=25.0)
            print(
                f"切页结果: switched={res.get('switched')} | current_page={res.get('current_page')} | "
                f"可用页码={res.get('available_pages')} | count={res.get('count')}"
            )
            print_jobs(res.get("jobs") or [])
        elif cmd == "apply":
            if len(parts) < 2:
                print("用法: apply <job_id>")
                continue
            params = {"job_id": parts[1], "title": "", "company": "", "target_page": 1}
            if active_tab_id:
                params["tab_id"] = active_tab_id
            res = await bridge.call("apply_job51_card", params, timeout=35.0)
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
            print(f"未知命令: {cmd}（支持 open / collect / page / apply / reload / status / quit）")

    server.close()
    await server.wait_closed()


def main() -> None:
    parser = argparse.ArgumentParser(description="51job 独立终端解析与采集测试工具")
    parser.add_argument("--takeover", action="store_true", help="若 8765 被 boss-deliver.exe 占用，自动关闭它以接管端口")
    parser.add_argument("--collect", type=int, default=0, help="非交互模式：直接采集指定数量的岗位并打印退出")
    parser.add_argument("--url", type=str, default="", help="配合 --collect 使用：先打开指定 51job 搜索 URL")
    args = parser.parse_args()
    asyncio.run(run_cli(args))


if __name__ == "__main__":
    main()
