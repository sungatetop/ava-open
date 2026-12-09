"""onion-sdk-client Python 版冒烟脚本（对齐 examples/smoke.rs）。

用法::

    python smoke.py <server_bin>

预期输出（4 步全 ok）::

    [smoke] spawn server: <server_bin>
    [smoke] session_id = onion-...
    [smoke] prompt message_id = m...
    [smoke] idle = True
    [smoke] calling shutdown ...
    [smoke] shutdown ok
"""

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from onion_sdk_client import OnionSdkClient  # noqa: E402


def main() -> None:
    server_bin = sys.argv[1] if len(sys.argv) > 1 else (
        r"target/release/onion-sdk-server.exe"
    )
    print(f"[smoke] spawn server: {server_bin}")
    client = OnionSdkClient.spawn(server_bin)
    print(f"[smoke] session_id = {client.session_id}")

    events = client.events()
    seen_turn_end = []

    def on_event(ev) -> None:
        seen_turn_end.append(ev)

    events.on("durable", on_event)  # 观察 durable 事件（TurnEnd 等）

    mid = client.prompt("请只回复两个字：收到", "followup")
    print(f"[smoke] prompt message_id = {mid}")

    idle = client.wait_idle(60_000)
    print(f"[smoke] idle = {idle}")
    if not idle:
        print("[smoke] FAILED: wait_idle 超时")
        client.kill()
        sys.exit(1)

    print("[smoke] calling shutdown ...")
    client.shutdown()
    print("[smoke] shutdown ok")


if __name__ == "__main__":
    main()
