"""BFCL 多轮评测 Python sidecar（stdio JSON-lines 协议）。

复用官方 bfcl_eval 的 env 类、执行器与 multi_turn_checker，零移植漂移：
- list_tools: BFCL 工具文档 → OpenAI function schema（dict→object 递归转换）。
- execute:    渲染 ava 原生 tool call 为官方 python 调用串，经
              execute_multi_turn_func_call 在持久实例上执行（state 跨轮保持）。
- score:      重放模型调用，走官方 multi_turn_checker（每轮 state-match +
              response 子序列检查），与 leaderboard 语义一致。

协议：每行一个 JSON。请求 {"id": N, "method": "...", "params": {...}}，
响应 {"id": N, "result": ...} 或 {"id": N, "error": "..."}。
"""

import copy
import json
import os
import re
import sys
from pathlib import Path

# gorilla 检出根：优先 BFCL_ROOT 环境变量（harness 注入），缺省按
# `<bench>/sidecar/bfcl_sidecar.py` 的本地布局推算。
BFCL_ROOT = Path(
    os.environ.get("BFCL_ROOT")
    or Path(__file__).resolve().parent.parent / "gorilla" / "berkeley-function-call-leaderboard"
)
sys.path.insert(0, str(BFCL_ROOT))

from bfcl_eval.constants.executable_backend_config import (  # noqa: E402
    CLASS_FILE_PATH_MAPPING,
    MULTI_TURN_FUNC_DOC_FILE_MAPPING,
)
from bfcl_eval.eval_checker.multi_turn_eval.multi_turn_checker import (  # noqa: E402
    multi_turn_checker,
)
from bfcl_eval.eval_checker.multi_turn_eval.multi_turn_utils import (  # noqa: E402
    execute_multi_turn_func_call,
)

FUNC_DOC_DIR = BFCL_ROOT / "bfcl_eval" / "data" / "multi_turn_func_doc"

# 官方 miss_func holdout 轮注入话术（base_handler.DEFAULT_USER_PROMPT_FOR_ADDITIONAL_FUNCTION_FC）
HOLDOUT_USER_MESSAGE = "I have updated some more functions you can choose from. What about now?"

# 评分命名空间与实时执行命名空间必须不同（官方靠 '-'/'_' 差异隔离实例缓存）。
SCORE_MODEL_NAME = "ava_check"
LIVE_MODEL_NAME = "ava_live"


def _load_class_docs(class_name: str) -> list[dict]:
    doc_file = MULTI_TURN_FUNC_DOC_FILE_MAPPING[class_name]
    docs = []
    with open(FUNC_DOC_DIR / doc_file, encoding="utf-8") as f:
        for line in f:
            if line.strip():
                docs.append(json.loads(line))
    return docs


def _dict_to_object(schema: dict) -> dict:
    """BFCL 文档 schema（type: dict）→ OpenAI JSON schema（type: object），递归。"""
    out = dict(schema)
    if out.get("type") == "dict":
        out["type"] = "object"
    props = out.get("properties")
    if isinstance(props, dict):
        out["properties"] = {k: _dict_to_object(v) if isinstance(v, dict) else v for k, v in props.items()}
    items = out.get("items")
    if isinstance(items, dict):
        out["items"] = _dict_to_object(items)
    return out


def _python_literal(value, indent: int = 0) -> str:
    """JSON 值 → 官方 python 调用串字面量（True/False/None、单引号字符串）。"""
    if value is None:
        return "None"
    if value is True:
        return "True"
    if value is False:
        return "False"
    if isinstance(value, str):
        return "'" + value.replace("\\", "\\\\").replace("'", "\\'") + "'"
    if isinstance(value, (int, float)):
        return repr(value)
    if isinstance(value, list):
        return "[" + ", ".join(_python_literal(v) for v in value) + "]"
    if isinstance(value, dict):
        return "{" + ", ".join(f"{_python_literal(str(k))}: {_python_literal(v)}" for k, v in value.items()) + "}"
    raise TypeError(f"unsupported literal type: {type(value)}")


def _render_call(call: dict) -> str:
    """{name, arguments} → 官方 python 调用串，如 cd(folder='document')。"""
    name = call["name"]
    args = call.get("arguments") or {}
    if not isinstance(args, dict):
        raise ValueError(f"arguments must be an object, got: {args!r}")
    parts = [f"{k}={_python_literal(v)}" for k, v in args.items()]
    return f"{name}({', '.join(parts)})"


def _render_calls(calls: list) -> list[str]:
    return [_render_call(c) for c in calls]


def _norm_entry_id(entry_id: str) -> str:
    return re.sub(r"[-./:]", "_", entry_id)


#### 方法实现 ####


def method_list_tools(params: dict) -> dict:
    """返回 OpenAI 格式工具数组。exclude: 需剔除的函数名（miss_func 初始隐藏）。"""
    tools = []
    for class_name in params["class_names"]:
        for doc in _load_class_docs(class_name):
            if doc["name"] in set(params.get("exclude", [])):
                continue
            tools.append(
                {
                    "type": "function",
                    "function": {
                        "name": doc["name"],
                        "description": doc["description"],
                        "parameters": _dict_to_object(doc["parameters"]),
                    },
                }
            )
    return {"tools": tools, "holdout_user_message": HOLDOUT_USER_MESSAGE}


def method_execute(params: dict) -> dict:
    """实时执行：在持久实例上跑模型调用，返回官方格式字符串结果。"""
    calls = _render_calls(params["calls"])
    results, _instances = execute_multi_turn_func_call(
        func_call_list=calls,
        initial_config=params["initial_config"],
        involved_classes=params["class_names"],
        model_name=LIVE_MODEL_NAME,
        test_entry_id=_norm_entry_id(params["entry_id"]),
        long_context=bool(params.get("long_context", False)),
        is_evaL_run=False,
    )
    return {"results": results}


def method_score(params: dict) -> dict:
    """官方评分：重放模型调用 + ground truth，multi_turn_checker 语义。"""
    model_calls_per_turn = [
        [_render_calls(step) for step in turn] for turn in params["model_calls"]
    ]
    test_entry = {
        "id": params["entry_id"],
        "initial_config": params["initial_config"],
        "involved_classes": params["class_names"],
    }
    result = multi_turn_checker(
        multi_turn_model_result_list_decoded=model_calls_per_turn,
        multi_turn_ground_truth_list=params["ground_truth"],
        test_entry=test_entry,
        test_category=params["category"],
        model_name=SCORE_MODEL_NAME,
    )
    return {"score": result}


METHODS = {
    "list_tools": method_list_tools,
    "execute": method_execute,
    "score": method_score,
}


def main() -> None:
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        request = json.loads(line)
        response_id = request.get("id")
        try:
            method = request["method"]
            if method == "ping":
                result = "pong"
            elif method in METHODS:
                result = METHODS[method](request.get("params", {}))
            else:
                raise ValueError(f"unknown method: {method}")
            response = {"id": response_id, "result": result}
        except Exception as e:  # noqa: BLE001 — 错误原样回传给 harness
            response = {"id": response_id, "error": f"{type(e).__name__}: {e}"}
        # 失败详情可能含 env 内部对象（Directory 等），default=str 兜底序列化。
        sys.stdout.write(json.dumps(response, ensure_ascii=False, default=str) + "\n")
        sys.stdout.flush()


if __name__ == "__main__":
    main()
