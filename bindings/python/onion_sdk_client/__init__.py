"""onion_sdk_client：onion-sdk-server 的 Python SDK client（对齐 Rust onion-sdk-client）。

零引擎依赖：纯协议库，spawn server 子进程，经 stdio JSON-RPC 帧通信。

用法::

    from onion_sdk_client import OnionSdkClient

    client = OnionSdkClient.spawn("target/release/onion-sdk-server.exe")
    print(client.session_id)

    events = client.events()          # 订阅事件流（prompt 前订阅，避免漏事件）
    mid = client.prompt("请只回复两个字：收到", "followup")
    idle = client.wait_idle(60_000)    # 阻塞至空闲（60s 超时）
    client.shutdown()

线程模型：后台 daemon 线程读 stdout 解析帧；响应经 `queue.Queue`
回填（`call` 阻塞 `get`）；事件经订阅队列广播（每订阅者独立 queue）。
"""

from __future__ import annotations

import json
import subprocess
import sys
import threading
import queue
from dataclasses import dataclass, field
from typing import Any, Callable, Iterator, Optional

PROTOCOL_VERSION = "1.0"


class RpcError(Exception):
    """JSON-RPC 错误响应。"""

    def __init__(self, code: int, message: str, data: Any = None):
        self.code = code
        self.message = message
        self.data = data
        super().__init__(f"RPC 错误 {code}：{message}")


@dataclass
class SessionEvent:
    """会话事件（与引擎 SessionEvent 同构；tag='type', snake_case）。

    属性按事件类型差异呈现；`type` 字段可作 discriminant。
    """

    type: str
    payload: dict[str, Any] = field(default_factory=dict)

    def __getattr__(self, name: str) -> Any:
        try:
            return self.payload[name]
        except KeyError:
            raise AttributeError(name) from None


@dataclass
class LiveEvent:
    """live 瞬时事件（同构）。

    事件类型：state_changed / durable / inbox_inserted / inbox_claimed /
    assistant_stream。`durable` 的 payload 是 SessionEvent。
    """

    type: str
    payload: dict[str, Any] = field(default_factory=dict)

    def __getattr__(self, name: str) -> Any:
        try:
            return self.payload[name]
        except KeyError:
            raise AttributeError(name) from None


class OnionSdkClient:
    """onion-sdk-server 子进程的 SDK client。"""

    def __init__(self) -> None:
        raise RuntimeError("请使用 OnionSdkClient.spawn()")

    # ------------------------------------------------------------------
    # spawn 与握手
    # ------------------------------------------------------------------

    @classmethod
    def spawn(cls, server_bin: str) -> "OnionSdkClient":
        """spawn server 子进程并握手 initialize。"""
        obj = object.__new__(cls)
        obj._proc = subprocess.Popen(
            [server_bin],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=None,  # inherit：server stderr 日志直通终端
        )
        obj._next_id = 1
        obj._pending: dict[int, queue.Queue[dict[str, Any]]] = {}
        obj._event_subscribers: list[queue.Queue[dict[str, Any]]] = {}
        obj._subscribers_lock = threading.Lock()
        obj._session_id = ""
        obj._start_reader()
        init = obj._call("initialize", {})
        obj._session_id = init.get("session_id", "")
        return obj

    # ------------------------------------------------------------------
    # 内部：帧收发
    # ------------------------------------------------------------------

    def _start_reader(self) -> None:
        """启动 stdout 读取线程（解析帧 → 事件/响应分发）。"""
        self._reader_thread = threading.Thread(
            target=self._reader_loop, daemon=True
        )
        self._reader_thread.start()

    def _reader_loop(self) -> None:
        """后台读 stdout：通知进事件总线，响应回 pending 队列。"""
        proc = self._proc
        assert proc.stdout is not None
        for line in proc.stdout:
            line = line.strip()
            if not line:
                continue
            try:
                msg = json.loads(line)
            except json.JSONDecodeError:
                continue
            method = msg.get("method")
            if method == "session.event":
                params = msg.get("params") or {}
                event = LiveEvent(
                    type=params.get("type", ""),
                    payload=params,
                )
                with self._subscribers_lock:
                    queues = list(self._event_subscribers.values())
                for q in queues:
                    q.put(event)
                continue
            req_id = msg.get("id")
            if req_id is not None:
                q = self._pending.pop(req_id, None)
                if q is not None:
                    q.put(msg)

    def _call(self, method: str, params: dict[str, Any]) -> dict[str, Any]:
        """同步阻塞调用。"""
        self._next_id += 1
        req_id = self._next_id
        q: queue.Queue[dict[str, Any]] = queue.Queue()
        self._pending[req_id] = q
        frame = {"jsonrpc": "2.0", "id": req_id, "method": method, "params": params}
        data = json.dumps(frame, separators=(",", ":")) + "\n"
        stdin = self._proc.stdin
        assert stdin is not None
        try:
            stdin.write(data.encode("utf-8"))
            stdin.flush()
        except (BrokenPipeError, OSError) as e:
            self._pending.pop(req_id, None)
            raise RpcError(-32000, f"写入失败：{e}") from e
        msg = q.get()  # 阻塞等待响应
        if "error" in msg:
            err = msg["error"]
            raise RpcError(err.get("code", -32603), err.get("message", ""), err.get("data"))
        return msg.get("result") or {}

    # ------------------------------------------------------------------
    # 公共 API
    # ------------------------------------------------------------------

    def events(self) -> "EventStream":
        """订阅事件流（返回可迭代对象；prompt 前订阅，避免漏事件）。"""
        q: queue.Queue[dict[str, Any]] = queue.Queue()
        with self._subscribers_lock:
            self._event_subscribers[id(q)] = q
        return EventStream(self, q)

    def prompt(self, message: str, partition: str = "followup") -> str:
        """投递消息（回执式），返回 message_id。"""
        result = self._call(
            "session/prompt", {"message": message, "partition": partition}
        )
        return result.get("message_id", "")

    def wait_idle(self, timeout_ms: Optional[int] = None) -> bool:
        """阻塞至空闲；返回是否空闲（超时返回 False）。"""
        result = self._call("session/wait", {"timeout_ms": timeout_ms})
        return bool(result.get("idle", False))

    def approve(self, approve: bool) -> bool:
        """审批回填；返回是否成功。"""
        result = self._call("approval/reply", {"approve": approve})
        return bool(result.get("ok", False))

    def set_mode(self, mode: str) -> None:
        """设置工作模式（chat/work）。"""
        self._call("session/mode", {"mode": mode})

    def compact(self) -> None:
        """请求压缩。"""
        self._call("session/compact", {})

    @property
    def session_id(self) -> str:
        """当前会话 id。"""
        return self._session_id

    # ------------------------------------------------------------------
    # 关闭
    # ------------------------------------------------------------------

    def shutdown(self) -> None:
        """优雅关闭：shutdown 请求 → server 退出 → wait 回收。"""
        try:
            self._call("shutdown", {})
        except Exception:
            pass
        self._proc.wait()

    def __enter__(self) -> "OnionSdkClient":
        return self

    def __exit__(self, *exc: Any) -> None:
        self.shutdown()

    def kill(self) -> None:
        """强杀（兜底）。"""
        self._proc.kill()
        self._proc.wait()


class EventStream:
    """事件订阅句柄（可迭代；支持回调注册）。"""

    def __init__(self, client: "OnionSdkClient", q: queue.Queue[dict[str, Any]]) -> None:
        self._client = client
        self._q = q

    def __iter__(self) -> Iterator[LiveEvent]:
        try:
            while True:
                yield self._q.get()
        finally:
            with self._client._subscribers_lock:
                self._client._event_subscribers.pop(id(self._q), None)

    def on(self, event_type: str, handler: Callable[[LiveEvent], None]) -> "EventStream":
        """注册回调（非阻塞消费；在 reader 线程执行）。"""
        def pump() -> None:
            for ev in self:
                if ev.type == event_type or event_type == "*":
                    handler(ev)
        threading.Thread(target=pump, daemon=True).start()
        return self
