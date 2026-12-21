---
title: ava SDK JSON-RPC stdio 出口实施方案
description: 对标 deepseek-harness 的 --profile sdk 设计，为 ava-server 新增自研 NDJSON JSON-RPC over stdio 出口，把 harness 能力暴露给任意语言宿主，前端 REST+WS 主链路保持不变。
keywords: json-rpc, stdio, sdk, ava-server, transport, approval, dsh-alignment
author: AI 助手
date: 2026-11-28
updated: 2026-11-28
status: done
category: solutions
---

# ava SDK JSON-RPC stdio 出口实施方案

## 1. 背景与目标

dsh（deepseek-harness）的 SDK 链路证明：把 Agent runtime 经 **newline-delimited JSON-RPC 2.0 over stdio** 暴露给宿主进程，可以让 Python/TS 等任意语言以子进程方式驱动完整 harness（会话、审批、事件流），零端口占用、零网络攻击面。

ava 当前前端主链路是 REST + WebSocket（同进程调用 harness），对 GUI 是正确选型；缺的是**跨语言脚本化驱动能力**。本方案落地"路径 A"：

- 新增一个 stdio JSON-RPC 出口（SDK 面），**不动**现有 `/v1/*` 与 `/ws/*` 主链路。
- 事件、审批语义完全复用现有 `SessionService` / `SessionEvent` / oneshot 审批桥。

> **范围更新（2026-12-19）**：本方案已升级为 [ADR-009](../decisions/adr-009-sidecar-transport-dual-mode-stdio-jsonrpc.md) 的施工蓝图（阶段 0）。ADR-009 将其 scope 从「仅 SDK 出口」扩展为「桌面生产主链路 stdio + HTTP 保留 dev/service」，并补充 Tauri 桥（阶段 1）与默认切换（阶段 2）。本方案正文的三子阶段设计、线协议契约保持不变，作为阶段 0 直接实施。
- 与现有 ACP stdio 模式（`AVA_ACP_STDIO=1`，`main.rs` 装配）保持形态对称。

## 2. 与 dsh 的对齐决策表

| 决策点 | dsh 做法 | ava 采用 | 理由 |
| --- | --- | --- | --- |
| 传输层 | 自研 `JsonRpcLineTransport`（~300 行 TS，零依赖） | 自研 Rust 版 `JsonRpcLineTransport`，零第三方 JSON-RPC 依赖 | 协议极简单；符合依赖治理（deny async-trait 等），避免引入 JSON-RPC 库 |
| 激活方式 | `--profile sdk` CLI flag | `AVA_SDK_STDIO=1` 环境变量 | 对称现有 `AVA_ACP_STDIO=1`（main.rs:304），边车 spawn 侧无需改 CLI |
| 事件透传 | harness `SessionEvent` 信封**原样**进 `session.event.params.event` | **原样透传** ava 的 `SessionEvent`（tagged enum，snake_case） | wire 契约已被 `event_tests.rs` 快照锁定，透传零转换成本 |
| 请求 id | `req_<uuid>` 字符串，客户端生成 | 同约定；server 反向请求 id 由 server 生成 | 对齐 dsh，便于未来客户端 SDK 复用 |
| prompt 语义 | `session/prompt` 异步受理 + `session/wait` 阻塞 | `session/prompt` 异步受理，**不提供** `session/wait` | ava 的 run host 本就 spawn 运行，宿主等 `run_end` 事件即可；`session/wait` 列 P2 |
| 审批 | 反向请求 `approval/request`，response 即回填 | 同款反向请求，response 回填 oneshot | 语义等价于现 `WsApprover` + `/v1/approvals/reply` |
| 快照/重连 | 无（client 层负责重启进程） | 无（单宿主独占管道，P2 再议） | stdio 面向脚本场景，生命周期短 |

**明确不做**：不改 HTTP/WS 主链路；不复用 ACP 模块代码（ACP 是标准协议面，SDK 是自有契约面，二者平行）；不新增 WS 形态（列 P2）。

## 3. 架构总览

```
宿主进程（Python / TS 脚本，或未来 CI 集成）
   │  spawn 子进程，注入 AVA_HOME / AVA_SDK_STDIO=1
   │  ⇅ NDJSON JSON-RPC 2.0（stdin / stdout，每行一帧）
ava-server（SDK stdio 模式，不启动 HTTP listener）
   │  同进程调用（无 IPC）
   ├─ SessionService::create / send / interrupt / subscribe
   ├─ broadcast::Receiver<SessionEvent> ──事件泵──▶ session.event notification
   └─ RpcApprover（oneshot）──反向请求──▶ approval/request ──response 回填──▶ 解除引擎 await
```

- stdout 是**纯协议通道**：SDK 模式下 tracing 及一切日志强制走 stderr（装配点确认，见 §6.5）。
- 进程退出：`shutdown` method 或 stdin EOF → 优雅收尾（abort 会话运行 → exit 0）。

## 4. 线协议契约

### 4.1 帧格式（与 dsh 完全一致）

```jsonc
// 请求（client→server 或 server→client 反向）
{"jsonrpc":"2.0","id":"req_<uuid>","method":"session/prompt","params":{...}}
// 响应
{"jsonrpc":"2.0","id":"req_<uuid>","result":{...}}
{"jsonrpc":"2.0","id":"req_<uuid>","error":{"code":-32601,"message":"method not found"}}
// 通知
{"jsonrpc":"2.0","method":"session.event","params":{"sessionId":"...","event":{...}}}
```

错误码：`-32700` 解析失败（坏行忽略，不发响应）、`-32601` 未知 method、`-32603` handler 内部错误、`-32602` 参数校验失败。

### 4.2 请求面（client→server）

| method | params | result | 映射到 |
| --- | --- | --- | --- |
| `initialize` | `{}` | `{serverInfo:{name:"ava-sdk-runtime",version},defaultModel,capabilities:["approval","interrupt"]}` | 只读 `SessionService` 元信息 |
| `session/create` | `{workspace?,model?,agent?}` | `{sessionId,workspace}` | `SessionService::create_chat`（L750） |
| `session/prompt` | `{sessionId,content:[{type:"text",text}]}` | `{accepted:true}` | `SessionService::send`（L2306） |
| `session/interrupt` | `{sessionId}` | `{}` | `SessionService::interrupt`（L2329） |
| `shutdown` | `{}` | `{}` | 收尾退出 |

未知会话 id 一律 `-32602`（`unknown session`）。参数缺失/类型错 `-32602`。

### 4.3 通知面（server→client）

| method | params | 说明 |
| --- | --- | --- |
| `session.event` | `{sessionId, event: SessionEvent}` | **SessionEvent 原样透传**（snake_case tagged enum，40+ 变体） |
| `events_dropped` | `{sessionId, missed}` | broadcast Lagged 时下发，宿主据此重新拉取（P2 提供 `session/history`） |

### 4.4 反向请求（server→client，必须回 response）

| method | params | result | 说明 |
| --- | --- | --- | --- |
| `approval/request` | `{sessionId,toolCallId,toolName,arguments}` | `{decision:"once"\|"always_tool"\|"always_command"\|"deny"}` | decision 枚举对齐现有 `ApprovalReply` |

response 缺字段 / 非法枚举 → 视为 `deny` 并记 stderr 警告（不阻塞引擎超过现有超时上限）。

## 5. 代码结构

```
ava/crates/ava-server/src/sdk/
├── mod.rs            # serve_stdio 入口 + 模块导出（对标 acp/mod.rs，~80 行）
├── transport.rs      # JsonRpcLineTransport：NDJSON 分帧 / pending map / 双向请求（~300 行）
├── protocol.rs       # 线协议类型契约：请求/通知/反向请求的 params-result 结构体（~250 行）
├── dispatch.rs       # onRequest 分发 switch + 会话注册表（~200 行）
├── events.rs         # broadcast → session.event 通知泵（~120 行）
├── approvals.rs      # RpcApprover：oneshot + 反向请求（~150 行）
├── transport_tests.rs / protocol_tests.rs / dispatch_tests.rs / events_tests.rs   # 兄弟测试文件（规范 5.3）
```

单文件（不含测试）均 <500 行，总实现 ~1100 行。

### 5.1 transport.rs（核心）

```rust
//! NDJSON JSON-RPC 2.0 传输层：每行一帧，读写分离，双向请求。
pub enum Frame {
    Request   { id: String, method: String, params: serde_json::Value },
    Notification { method: String, params: serde_json::Value },
    Response  { id: String, result: Option<Value>, error: Option<RpcError> },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcError { pub code: i32, pub message: String, #[serde(skip_serializing_if = "Option::is_none")] pub data: Option<Value> }

pub struct JsonRpcLineTransport {
    tx: mpsc::Sender<String>,                       // 写任务唯一入口（stdout 无锁竞争）
    pending: Mutex<HashMap<String, oneshot::Sender<Frame>>>,   // id → 回音
    next_server_id: AtomicU64,
}

impl JsonRpcLineTransport {
    /// spawn 读任务（stdin 按行解码）与写任务（mpsc → stdout）。
    pub fn spawn(reader: impl AsyncRead + Unpin + Send + 'static,
                 writer: impl AsyncWrite + Unpin + Send + 'static) -> (Arc<Self>, ReadLoop);

    /// server 主动发请求（用于 approval/request 反向调用），等待 response。
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, RpcError>;

    /// 发通知（session.event 等），失败仅记 stderr，不 panic。
    pub fn notify(&self, method: &str, params: Value) -> Result<(), RpcError>;

    /// 注册 client→server 请求的处理器（dispatch 实现）；反向请求的 response 由读循环自动回填 pending。
    pub fn set_request_handler(&self, handler: Arc<dyn Fn(Frame) -> BoxFuture<Result<Value, RpcError>> + Send + Sync>);
}
```

关键行为：

- **读循环**：`BufReader::lines` 逐行 `serde_json::from_str` → `Frame` 分流：`Response` 回填 `pending.remove(id)`；`Request` 交给 handler；`Notification` 当前协议无 server 侧消费，忽略。解析失败（坏行）静默忽略 + stderr 计数。
- **写任务**：`mpsc::Receiver<String>` → `write_all` + `write_all(b"\n")` + flush，串行化 stdout。
- **取消语义**：Rust 无 AbortSignal 对应物；宿主断开（EOF）→ 读循环结束 → 所有 pending sender 被 drop，等待方收到 `RpcError{code:-32603}`（cancelled），上层据此收尾。
- 编码安全：行内容 `String` 直接来自 `lines()`（UTF-8 无效行返回 Err → 忽略），天然规避 dsh 在 TS 侧需 `StringDecoder` 处理的 UTF-8 边界问题。

### 5.2 protocol.rs（类型契约）

- 请求 params/result 结构体：`InitializeParams/InitializeResult`、`CreateSessionParams/CreateSessionResult`、`PromptParams/PromptResult`、`InterruptParams`、`ShutdownResult`。
- 通知 params：`SessionEventParams { session_id: String, event: crate::session_run::event::SessionEvent }`（直接引用权威枚举，**不复制定义**）、`EventsDroppedParams`。
- 反向请求：`ApprovalRequestParams { session_id, tool_call_id, tool_name, arguments: Value }`、`ApprovalDecision`（枚举四值，`#[serde(rename_all = "snake_case")]`）。
- 常量：`pub const SERVER_NAME: &str = "ava-sdk-runtime";` 与 method 名常量（`METHOD_PROMPT` 等），dispatch 引用常量避免裸字符串漂移。

### 5.3 dispatch.rs（分发 + 会话注册表）

```rust
pub struct SdkDispatch {
    sessions: Arc<SessionService>,
    events: EventPumpRegistry,          // session_id → 通知泵 JoinHandle
    approvals: RpcApprover,
    default_model: String,
}

impl SdkDispatch {
    pub async fn handle_request(&self, frame: Frame) -> Result<Value, RpcError>;
}
```

- `initialize` → 返回 `serverInfo/defaultModel/capabilities`。
- `session/create` → `sessions.create_chat(...)` → 注册事件泵（`events::start`）→ 注入 `RpcApprover` 到该会话的 run 宿主（对标 WsApprover 装配点）。
- `session/prompt` → `sessions.send(id, content...)` → `{accepted:true}`；非法会话 `-32602`。
- `session/interrupt` → `sessions.interrupt(id)`。
- `shutdown` → 触发全局收尾（abort 泵 → transport 关闭 → exit 0），由 `mod.rs` 监听。
- 未知 method → `-32601`。

### 5.4 events.rs（通知泵）

```rust
pub async fn pump(session_id: String, mut rx: broadcast::Receiver<SessionEvent>, transport: Arc<JsonRpcLineTransport>)
```

- `recv().await` → `transport.notify("session.event", ...)`；`Err(Lagged(n))` → `notify("events_dropped", {missed:n})` 后继续（不重建）。
- `session.event.params.event` 即 `SessionEvent` 原样序列化结果。

### 5.5 approvals.rs（RpcApprover）

```rust
pub struct RpcApprover {
    transport: Arc<JsonRpcLineTransport>,
    sessions: Arc<SessionService>,      // 用于把 approver 接进会话 run 宿主
}
```

- 对标 [ws_approver.rs](file:///c:/workspace/SuperAI4/ava/crates/ava-server/src/approval/ws_approver.rs)：实现 harness `Approver` trait；`authorize` → `transport.request("approval/request", params)`，response.decide 映射为授权结果。
- 超时与"会话级 Grants（always_*）"逻辑**直接复用现有实现**，仅替换传输腿：本方案的 `RpcApprover` 与 `WsApprover` 平级，装配在 SDK 会话上。

### 5.6 mod.rs（入口）

```rust
pub struct SdkContext { sessions: Arc<SessionService>, workspace_root: PathBuf, default_model: String }
pub async fn serve_stdio(ctx: SdkContext) -> anyhow::Result<()>;
```

- 构造 transport（stdin/stdout）→ 构造 dispatch → `set_request_handler` → 监听 `shutdown` 请求与 stdin EOF → 收尾。

## 6. 关键设计细节

### 6.1 装配（main.rs，~40 行）

在 `AVA_ACP_STDIO` 分支（main.rs:303-337）之后新增对称分支：

```rust
if std::env::var("AVA_SDK_STDIO").map(|v| v == "1" || v.eq_ignore_ascii_case("true")).unwrap_or(false) {
    let default_model = std::env::var("AVA_DEFAULT_MODEL").unwrap_or_else(|_| {
        eprintln!("sdk stdio: 未设置 AVA_DEFAULT_MODEL，无法确定默认模型；请显式配置后重试");
        std::process::exit(1);
    });
    let base_url = std::env::var("AVA_SDK_BASE_URL")
        .or_else(|_| std::env::var("AVA_ACP_BASE_URL"))
        .unwrap_or_else(|_| "http://172.17.114.48/v1".to_string());
    let api_key = std::env::var("AVA_SDK_API_KEY").or_else(|_| std::env::var("AVA_ACP_API_KEY")).unwrap_or_default();
    state.sessions.register_fallback_provider("sdk-stdio", base_url, (!api_key.is_empty()).then_some(api_key));
    match ava_server::sdk::serve_stdio(SdkContext::new(state.sessions, workspace_root, default_model)).await {
        Ok(()) => return,
        Err(e) => { eprintln!("sdk stdio error: {e}"); std::process::exit(1); }
    }
}
```

- 对齐 P2-d-3 决策：`AVA_DEFAULT_MODEL` 缺失**明确报错退出**，不静默回退。
- `AVA_SDK_BASE_URL/API_KEY` 缺省回退 `AVA_ACP_*`：同一台冒烟机两模式免重复配置。

### 6.2 stdout 纯净性

SDK 模式下任何写 stdout 的日志都会污染协议流。装配点强制：tracing subscriber writer 指向 stderr；`ava-server` 现有日志初始化处按 `AVA_SDK_STDIO` 分流。验收标准：协议测试中 stdout 出现的每一行都必须能被 `serde_json` 解析为合法 JSON-RPC 帧。

### 6.3 会话生命周期

- 一个 stdio 实例可开多会话（每会话一个通知泵），但当前阶段宿主约定单会话串行使用。
- stdin EOF / `shutdown`：先 `interrupt` 所有活跃会话 → abort 泵 → drop transport → `exit(0)`；不等待 run 自然结束（引擎侧已有超时）。

### 6.4 鉴权边界

stdio 管道由父进程 spawn，**信任管道，无 token**（同 dsh/ACP stdio）。WS 形态若在 P2 引入，必须收敛到 `origin_guard` 白名单 + token（解决 ACP WS `allow_any_origin` 的既有宽松点）。

### 6.5 规范合规

- 无 `unwrap/expect`（workspace lint deny，测试内豁免）；`uninlined_format_args`、`collapsible_if` 全量遵守。
- 测试一律独立 `*_tests.rs` 兄弟文件挂载（规范 5.3）；临时目录用 `ava_sdk_<pid>` 命名并清理。
- 不新增第三方依赖（`serde_json` / `tokio` / `uuid` 均已在 workspace）。

## 7. 分阶段实施

每阶段独立可评审、可回滚，总规模 ~1140 行（不含测试），符合单次变更 ≤800 行约束。

### 阶段 1：协议层（~550 行 + 测试）

- 新增 `sdk/protocol.rs` + `sdk/transport.rs` + 两份兄弟测试；`mod.rs` 暂只导出两文件。
- 验收：`cargo test -p ava-server sdk::` 全绿——帧编解码往返、pending 回填、并发 50 请求无串帧、坏行忽略、EOF 后 pending 全部取消。测试用 `tokio::io::duplex` 双端对打，无真实 IO。

### 阶段 2：分发与事件（~450 行 + 测试 + 装配）

- 新增 `sdk/dispatch.rs` + `sdk/events.rs` + `mod.rs::serve_stdio`；main.rs 新增 `AVA_SDK_STDIO` 分支与日志 stderr 分流。
- 集成测试 `ava-server/tests/sdk_stdio.rs`：duplex 宿主端跑通 `initialize → session/create → session/prompt（本地 fallback provider，真实 API）→ 收到 session.event 直至 run_end → interrupt → shutdown`。
- 验收：脚本化端到端冒烟通过（冒烟用 local 供应商 `sk-iBah...`/`Qwen3.8-27B`，输出截图留证）；HTTP 主链路 `cargo test -p ava-server` 全量回归无影响。

### 阶段 3：审批反向请求（~140 行 + 测试）

- 新增 `sdk/approvals.rs`；`session/create` 装配 `RpcApprover`；快照测试把 `session.event`、`approval/request` 的 wire 形状锁定（对标 `event_tests.rs`）。
- 验收：手工冒烟——让模型调用需审批的命令，宿主端收到 `approval/request`，回复 `deny`/`once` 后引擎正确解除 await；`always_tool` 写入会话 Grants。

## 8. 测试计划汇总

| 层 | 文件 | 覆盖 |
| --- | --- | --- |
| 单测 | `transport_tests.rs` | 编解码、pending 匹配、取消、坏行、并发 |
| 单测 | `protocol_tests.rs` | params/result 序列化、decision 枚举、snake_case |
| 单测 | `dispatch_tests.rs` | method 分发、-32601/-32602、未知会话 |
| 单测 | `events_tests.rs` | Lagged → events_dropped、透传形状 |
| 集成 | `tests/sdk_stdio.rs` | duplex 宿主全链路（真实 API，local 供应商） |
| 快照 | `tests/sdk_wire_snapshot.rs` | session.event / approval/request 帧形状锁定 |

## 9. 风险与开放问题

1. **stdout 污染**：除 tracing 外，需排查依赖库直写 stdout 的路径（阶段 2 装配时统一确认）。
2. **send 语义差异**：`SessionService::send` 内部行为（是否同步等待首个事件）在实现 `session/prompt` 时以实际代码为准调整 result 字段，契约面只承诺 `accepted`。
3. **审批超时归属**：现 `WsApprover` 的超时实现若耦合 WS 层，阶段 3 需将超时上移到 Approver 公共层（不复制逻辑）。
4. **多会话并发事件交错**：通知泵按会话串行，跨会话无顺序保证——契约注明"仅同 sessionId 内有序"。

## 10. 后续扩展（P2，不在本方案范围）

- `session/wait`（阻塞至 run_end）、`session/history`（重放拉取）、`session/resume`。
- Python SDK 包（对标 dsh `python/sdk`，线协议已兼容）。
- WS 形态 JSON-RPC 出口（origin 白名单 + token）。
- plan/question/directory 授权平行走线（对齐现有四个 REST 回填端点）。
