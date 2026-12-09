# Hooks 演示插件

生命周期钩子演示插件，用于验证 ava hooks 运行时链路（对齐 claude-code / Codex 插件格式规范）。

## 组件构成

| 组件 | 位置 | 说明 |
| --- | --- | --- |
| 钩子声明 | `hooks/hooks.json` | `{"hooks": {...}}` 嵌套形态，与 claude-code / Codex 完全一致 |
| MCP server | `mcp.json` | 插件独立声明，`demo` stdio server 由 `node ./mcp/demo-server.mjs` 启动 |
| 演示 server | `mcp/demo-server.mjs` | 无依赖的最小 MCP stdio server（initialize / tools/list / tools/call） |

## 钩子清单

| 事件 | matcher | handler | 行为 |
| --- | --- | --- | --- |
| SessionStart | - | command | 向工作区 `.ava-hooks-demo.log` 追加一行启动记录（stdin 携带会话 JSON payload） |
| UserPromptSubmit | - | command | 追加提示词记录 |
| UserPromptSubmit | - | command | 输出 `hookSpecificOutput.additionalContext`，演示上下文注入 |
| PreToolUse | `WriteFile\|EditFile` | command | 目标文件为 `.env` 时 exit 2 阻断，演示权限拦截 |
| PostToolUse | `WriteFile` | mcp_tool | 调用插件自带 MCP server 的 `note` 工具，server 端记录到 `mcp/calls.log` |

## 验证方式（冒烟）

1. 启用本插件后新建会话：工作区应出现 `.ava-hooks-demo.log` 且含 `SessionStart` 行；
2. 发送任意消息：日志追加 `UserPromptSubmit` 行，且回合上下文注入 `Hooks demo` 附加上下文；
3. 让模型写 `.env`：应被 `PreToolUse` 钩子阻断（stderr 反馈）；
4. 让模型 Write 任意文件：`mcp/calls.log` 出现 `tools/call note` 记录，验证 mcp_tool → 插件 mcp.json → stdio server 全链路。

## 说明

- 钩子命令经 shell 执行（Windows 为 PowerShell，其余为 sh），工作目录为会话工作区，
  stdin 为 JSON payload（`hook_event_name` / `session_id` 等，对齐 claude-code）。
- `commandWindows` 字段对齐 Codex：Windows 平台优先使用，缺省回退通用 `command`。
- `mcp_tool` 钩子的 `server` 字段填插件 `mcp.json` 的逻辑名（如 `demo`）；
  运行时由会话层路由到该插件 server（复用 MCP 连接池）。
