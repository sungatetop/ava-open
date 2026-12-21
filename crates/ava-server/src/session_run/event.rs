//! `SessionEvent` — server 侧事件通道契约（M10，设计
//! `docs/ava-server/design/ava-m10-engine-removal-design.md` §4.2）。
//!
//! 会话事件广播唯一契约权威：**序列化 JSON 形状**为
//! `{ "type": "<snake_case>", ...fields }`（前端锚点
//! `ava-app/src/types/engine.ts`），对前端与跨会话 Inbox 消费方保持稳定。
//!
//! 单一 flat 枚举（E2 事件统一）：原 `LoopEvent`（主循环事件，由 harness
//! `AgentEvent` 经复合 sink 映射，见 [`super::sink`]）与 `DomainEvent`（审批/
//! 插话/压缩/子代理/通知等，M7/M8/M9 契约，server 各桥直接发射）的变体上提
//! 合并，中间信封层删除；wire 名与 JSON 形状逐字节不变（快照锁定见
//! [`super::event::tests`]）。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use ava_harness::transcript::TranscriptContextUsage;
use ava_harness::TurnReason;
use ava_providers::Usage;

/// 上下文占用快照（随 `usage_updated` / `run_end` 下发；与落盘类型同构）。
pub type ContextUsage = TranscriptContextUsage;

/// 一轮 run 的用量快照（`usage_updated` / `run_end` / `step_end` 载荷；
/// `input_tokens` 为未命中缓存的新鲜输入，`cache_read_tokens` / `cache_write_tokens`
/// 为提示缓存读/写分项，`cached_tokens` 恒等于两者之和（保留给既有消费方），
/// `cost_usd` 为 run 内累计美元成本）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageSnapshot {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost_usd: f64,
}

impl From<&Usage> for UsageSnapshot {
    /// 内核 provider 用量 → 会话快照（E3 转换收敛：单次模型调用的换算口径
    /// 收敛到唯一实现，`step_end` / `usage_updated` / run 内累计三处消费
    /// 同一入口）。`cached_tokens` 为 cache read/write 之和；读写分项一并下发，
    /// 供前端按 `read / (input + read + write)` 派生缓存命中率。`cost_usd` 在
    /// provider 层不可得，取零（成本只在子代理 presentation 路径累计）。
    fn from(usage: &Usage) -> Self {
        let cache_read_tokens = usage.cache_read as u64;
        let cache_write_tokens = usage.cache_write as u64;
        Self {
            input_tokens: usage.input_tokens as u64,
            output_tokens: usage.output_tokens as u64,
            cached_tokens: cache_read_tokens + cache_write_tokens,
            cache_read_tokens,
            cache_write_tokens,
            cost_usd: 0.0,
        }
    }
}

impl std::ops::AddAssign<&Usage> for UsageSnapshot {
    /// 累加一次模型调用的用量（run 内累计口径）。复用 [`From`] 的换算，
    /// 缓存合并公式只此一处；`cost_usd` 不动（provider 层不可得）。
    fn add_assign(&mut self, usage: &Usage) {
        let delta = Self::from(usage);
        self.input_tokens += delta.input_tokens;
        self.output_tokens += delta.output_tokens;
        self.cached_tokens += delta.cached_tokens;
        self.cache_read_tokens += delta.cache_read_tokens;
        self.cache_write_tokens += delta.cache_write_tokens;
    }
}

/// 单项上下文注入（`turn_context` 事件载荷；live-only）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextEntry {
    /// 注入类别：`system_section` | `meta_context` | `memory_recall` | `hook_context` | `tool_pool`。
    pub kind: String,
    /// 来源：分节名 / meta 来源标签 / 钩子事件名 / `memory` / `tool_pool`。
    pub source: String,
    /// 展示描述（如分节标题、命中记忆文件列表）。
    pub detail: String,
    /// 注入字符数（前端可估算 token）。
    pub chars: usize,
}

/// 一个交付文件坐标（`deliverables_presented` 事件载荷；内容留在源文件）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresentedFileRef {
    /// 绝对路径（前端 `openPath` 打开用）。
    pub path: String,
    /// 展示路径（工作区内相对路径，posix 分隔）。
    pub display: String,
    /// 模型给用户的简短描述（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// 会话事件（M10d 起广播通道类型即 `broadcast::Sender<SessionEvent>`）：
/// 单一 flat 枚举，序列化为 `{ "type": <snake_case 变体名>, ...fields }`
/// 信封（E2 事件统一，原 `LoopEvent`/`DomainEvent` 变体上提合并）。
///
/// 变体大小差异（`Message` 载荷较大）为已知取舍：广播栈上按 enum 尺寸分配，
/// Box 化需改动 100+ 构造/匹配点且广播路径非热路径，收益不抵改动面。
#[expect(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionEvent {
    // ============ 主循环事件族（原 `LoopEvent`：harness `AgentEvent` → 前端
    // 契约映射，字段名与前端逐项一致） ============
    /// 一轮对话开始。`uuid` 为本 run 主输入
    /// user item 的血缘 uuid（同源生成）；`run_id` 为 run 锚点；`source` 为
    /// 来源（`user` / `meta`）。
    TurnStart {
        input: String,
        #[serde(default)]
        uuid: String,
        #[serde(default)]
        run_id: String,
        #[serde(default)]
        source: String,
    },
    /// 流式文本增量（锚点 `AssistantDelta`）。
    AssistantDelta { text: String },
    /// 流式思考增量（display-only；锚点 `ReasoningDelta`）。
    ReasoningDelta { text: String },
    /// 工具参数流式生成开始（锚点 `StreamDelta::ToolCallStart`）：LLM 正在生成
    /// 工具调用参数（大文件写入等场景可持续数十秒），先于 `ToolStart`
    /// （执行期）发射，前端建「正在生成参数」行。
    ToolCallStart { call_id: String, name: String },
    /// 工具参数流式生成增量（锚点 `StreamDelta::ToolCallInput`）：`delta` 为本条
    /// partial JSON 原样增量（对齐 pi `toolcall_delta` / dsh `tool-call-delta`），
    /// 前端按 `call_id` 累积还原参数流；`chars` 为调用内累计字符数（进度展示）。
    ToolCallDelta {
        call_id: String,
        delta: String,
        chars: u64,
    },
    /// 完整助手消息（锚点 `AssistantMessage`）；`uuid` 与 assistant item 同源。
    AssistantMessage {
        text: String,
        tool_calls: Vec<String>,
        #[serde(default)]
        uuid: String,
    },
    /// 工具开始执行（锚点 `ToolExecutionStart`；`call_id` 供 start/end 精确配对，
    /// `turn`/`step` 为轮内步坐标）。
    ToolStart {
        turn: u32,
        step: u32,
        #[serde(default)]
        call_id: String,
        name: String,
        args: Value,
    },
    /// 工具执行进度（锚点 `ToolExecutionUpdate` 恢复透传；`partial` 为工具侧
    /// 增量输出文本，live-only）。
    ToolProgress { call_id: String, partial: String },
    /// 工具执行结束（锚点 `ToolExecutionEnd`）：`is_error` 区分成败（denied 形态
    /// = `is_error` + `reason` 携带拒绝原因、`result` 为 None）；`result` 为结果
    /// 文本；`uuid` 与 tool_result item 同源（R4 血缘对键）。
    ToolEnd {
        turn: u32,
        step: u32,
        #[serde(default)]
        call_id: String,
        name: String,
        is_error: bool,
        reason: Option<String>,
        result: Option<String>,
        #[serde(default)]
        uuid: String,
    },
    /// 一步结束（锚点 `StepEnd`；一次 LLM 调用计一步，finally 语义——错误/取消
    /// 步同样发射；`usage` 为本步 assistant 用量）。
    StepEnd {
        turn: u32,
        step: u32,
        usage: UsageSnapshot,
    },
    /// 一次模型调用产生新用量（锚点 `UsageUpdated`；`usage` 为 run 内累计，
    /// `context` 为本次调用后的上下文占用快照）。
    UsageUpdated {
        usage: UsageSnapshot,
        context: Option<ContextUsage>,
    },
    /// 单轮收口（锚点 `TurnEnd`，每 turn 一次轻载荷）：`reason` 为本 turn 收口
    /// 原因；run 级终态由 `RunEnd` 权威携带（一帧说清）。
    TurnEnd { turn: u32, reason: TurnReason },
    /// run 终态（锚点 `AgentEnd`，对齐 cc `result` 一帧说清）：`outcome` =
    /// `completed` / `interrupted` / `model_error` / `max_turns_exceeded`；`reason`
    /// 为内核收口原因（与 outcome 的差异 = 宿主 cancel 兜底窗口）；`iterations`
    /// 为完成 turn 数（对齐 cc `num_turns`）；`errors` 仅 `model_error` 携带模型
    /// 错误详情（退役独立 `error` / `interrupted` 事件）；`uuid` 与 result item
    /// 落盘同源。
    RunEnd {
        #[serde(default)]
        run_id: String,
        outcome: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<TurnReason>,
        iterations: u32,
        usage: UsageSnapshot,
        context: Option<ContextUsage>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        errors: Option<Vec<String>>,
        #[serde(default)]
        uuid: String,
    },

    // ============ 领域事件族（原 `DomainEvent`：审批/插话/压缩/子代理/通知等，
    // M7/M8/M9 契约；发射方为复合 sink（审批 pending 接线）、steering 提交
    // 路径、压缩策略、子代理桥） ============
    /// 需要用户审批（锚点 `PermissionRequired`；`request` 复用 `ava-tools`
    /// 审批族类型）。
    PermissionRequired {
        request: ava_harness::tools::PermissionRequest,
    },
    /// Auto 档需审批调用的 AI 审核结果（锚点 `ApprovalAutoReviewed`；
    /// live-only，仅展示：ADR-020 闸门语义下 `decision` ∈ `allow`（静默放行，
    /// 不弹卡）/ `deny`（弹卡建议拒绝）/ `failed`（审核失败弹卡转人工），
    /// `risk` ∈ `low` / `medium` / `high`（失败时 None），`reason` 为审核意见
    /// 或失败原因，`latency_ms` 为审核耗时）。
    ApprovalAutoReviewed {
        tool_call_id: String,
        tool_name: String,
        decision: String,
        risk: Option<String>,
        reason: String,
        latency_ms: u64,
    },
    /// 请求授予目录（锚点 `DirectoryRequested`）。
    DirectoryRequested {
        reason: String,
        path: String,
        writable: bool,
    },
    /// 向用户提问（锚点 `QuestionRequested`）。
    QuestionRequested {
        message: String,
        schema: Value,
        tool_call_id: String,
    },
    /// 提出计划（锚点 `PlanProposed`）。
    PlanProposed { plan: String },
    /// 审批/提问/目录/计划待决条目收敛终态（锚点 `ApprovalResolved`；live-only）：
    /// 任一收敛路径（人工回填、回合取消/中断、run 收尾清扫、陈旧回填兜底）必发
    /// 一条，前端凭 `kind` + `key` 精确收卡——对齐 dsh `approval/asked` ↔
    /// `approval/decided` 必闭合审计对的前端形态。
    ApprovalResolved {
        /// 条目类型：`approval` / `question` / `directory` / `plan`。
        kind: String,
        /// 条目键：审批/提问 = `tool_call_id`；目录授权 = `path`；计划 = plan 文本。
        key: String,
        /// 终态：审批 `approved` / `denied` / `cancelled`；提问 `answered` /
        /// `cancelled`；目录 `granted` / `denied` / `cancelled`；计划 `approved` /
        /// `keep_planning` / `dismissed` / `cancelled`。
        outcome: String,
    },
    /// steering 插话已入队，待注入（journal 落盘 + 广播成对；`id` 供撤回/编辑
    /// 定位与 `InputInjected` 同源配对，气泡 queued → injected 状态机锚点）。
    InputQueued { id: String, text: String },
    /// steering 插话已注入并落盘（journal 配对落盘 + 广播；锚点 `InputInjected`；
    /// `id` 与 `InputQueued` 同源，通知类注入（无 queued 记录）id 为空）。
    InputInjected {
        id: String,
        text: String,
        #[serde(default)]
        uuid: String,
    },
    /// steering 插话已撤回（journal 落盘 + 广播成对）。
    InputQueuedCancelled { id: String },
    /// steering 插话已编辑（journal 落盘 + 广播成对）。
    InputQueuedUpdated { id: String, text: String },
    /// 系统通知（锚点 `Notice`；`kind` 区分类型，`usage` 仅 compacted 携带）。
    Notice {
        kind: String,
        text: String,
        #[serde(default)]
        uuid: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<ContextUsage>,
    },
    /// 压缩开始（bracket 开，设计 §6.5；`source` = auto / manual / reactive）。
    CompactionStart { source: String },
    /// 压缩摘要（update 态，位于 start…end 之间，设计 §6.5）：`text` 为摘要
    /// 全文（UI 分隔线内容），pre/post 为前后占用估算；`uuid` 与 compacted
    /// notice item 落盘同源（live 分隔线 / 重读投影对键）。
    CompactionSummary {
        text: String,
        messages_summarized: usize,
        pre_tokens: u32,
        post_tokens: u32,
        #[serde(default)]
        uuid: String,
    },
    /// 工具结果裁剪（锚点 `CompactionEvent::Prune`，D6）：确定性段首次裁剪
    /// 的轻量系统行——`count` 条 · `tokens_saved` 账面差价。
    CompactionPrune { count: usize, tokens_saved: u32 },
    /// 压缩终态（bracket 闭，2/3 态，设计 §6.5）：失败/取消是 `outcome`
    /// （completed / failed / cancelled）取值——退役 `compaction_failed` /
    /// `compaction_cancelled` 独立事件（原因独立成事件违规）；`reason` 仅
    /// failed 携带；失败/取消时 pre/post/计数为零值占位。
    CompactionEnd {
        outcome: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        pre_compact_tokens: u32,
        post_compact_tokens: u32,
        messages_summarized: usize,
        context: Option<ContextUsage>,
        /// 失败/中止终态可见 notice 的落盘 uuid（`compact_failed` /
        /// `compaction_cancelled`）：live 端就地转终态时以此为 message id，
        /// 与 reload 投影（落盘 id）同键——两侧渲染单源、不产生重复分隔线。
        /// completed 或无落盘时为空串（跳过序列化，旧客户端兼容）。
        #[serde(default, skip_serializing_if = "String::is_empty")]
        uuid: String,
    },
    /// TodoWrite 列表更新（锚点 `TodoUpdated`；sink `on_tool_end` 于 TodoWrite
    /// 成功落定后从 `details.newTodos` 发射，前端任务面板实时刷新）。
    TodoUpdated { todos: Vec<Value> },
    /// 子代理开始（M9b 桥）。
    SubagentStarted { label: String },
    /// 子代理完成（M9b 桥；agent_id 供前端并发收尾精确归位，缺失回退 label）。
    SubagentDone {
        label: String,
        result: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
    },
    /// 子代理实时进度（M9b 桥）。
    SubagentProgress {
        label: String,
        agent_id: String,
        thought: String,
        /// thinking 尾段快照（thinking 模型推理文本最新动向；缺省无 thinking）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thought_thinking: Option<String>,
        last_tool: Option<String>,
        #[serde(default)]
        last_tool_args: Option<Value>,
        #[serde(default)]
        last_tool_status: Option<String>,
        #[serde(default)]
        last_tool_result: Option<String>,
        tool_count: u32,
        tokens: u32,
    },
    /// 后台任务创建（锚点 `TaskCreated`；Worker 成功时经 presentation 声明发射）。
    TaskCreated { task_id: String, kind: String },
    /// 后台任务终态（锚点 `TaskEnd`；2/3 态模型——`task_completed` / `task_failed`
    /// 合并退役，终态携带原因：outcome = completed / failed，`error` 仅 failed
    /// 携带；来源 = 工具 presentation 声明，见 harness `ToolPresentation::TaskEnd`）。
    TaskEnd {
        task_id: String,
        outcome: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// 孤儿消息 tombstone（锚点 `Tombstone`）。
    Tombstone { message: String },
    /// 每 turn 注入清单（锚点 `TurnContext`；live-only）。
    TurnContext { entries: Vec<ContextEntry> },
    /// 模型请求瞬时错误自动重试（锚点 `ProviderRetrying`；live-only）。
    ProviderRetrying {
        attempt: u32,
        max_retries: u32,
        delay_ms: u64,
        reason: String,
    },
    /// 钩子聚合执行完成（锚点 `HookExecuted`；live-only）。
    HookExecuted {
        hook_event: String,
        matcher: Option<String>,
        hook_count: u32,
        blocked: bool,
        permission: Option<String>,
        error_count: u32,
        context_count: u32,
        duration_ms: u64,
    },
    /// 本轮改动文件就绪（live-only，借鉴 dsh `workspace/changes`）：摘要与
    /// 逐文件 diff 由 `ChangesStore` 持有，前端凭 `turn_uuid` 把卡片归位到
    /// 对应轮次、凭 `seq` 经 HTTP 按需拉取。仅广播不落盘（log-only）。
    WorkspaceChanges { turn_uuid: String, seq: u64 },
    /// 本轮交付文件宣告（live-only，借鉴 dsh `deliverables/presented`）：
    /// `Present` 工具成功后由 sink 发射，仅记录坐标（绝对路径 + 展示路径 +
    /// 描述）不复制内容，前端凭 `turn_uuid` 归位轮尾、系统默认程序打开。
    DeliverablesPresented {
        turn_uuid: String,
        files: Vec<PresentedFileRef>,
    },

    // ============ 投影族（原元组变体：手写 Serialize 的等价 derive 形态——
    // struct 变体携带 `message` / `messages` 包裹字段，type 名经 rename 保留） ============
    /// 投影消息（`message_upserted`）：终态 item 落盘即经与 reload 同源的
    /// `item_to_message` 投影下发，前端按 uuid upsert——live/reload 单一投影
    /// （R4 同构由构造保证），前端终态事件折叠逻辑逐步退役。
    #[serde(rename = "message_upserted")]
    Message {
        /// 投影消息载荷（与 reload 同源的 `item_to_message` 产物）。
        message: crate::sessions::MessageDto,
    },
    /// 投影快照（`messages_state`，S5；WS 订阅即发）：会话消息投影快照，
    /// 断线重连 / 后加入者以快照对齐 live 态（pi 快照语义）；快照与
    /// 订阅缓冲窗口的重叠由前端按 uuid 幂等合并。
    ///
    /// 演进 B 两形态：**全量快照**（`cursor` / `has_more` 均为 None，不序列化，
    /// 整体替换语义——旧客户端与 Canvas 内嵌聊天兼容路径，wire 形状不变）与
    /// **尾窗快照**（WS 升级带 `window` 查询参数时下发，只含尾部完整轮次窗口，
    /// 对齐 dsh follow 快照，消除长会话全量投影传输）；前端凭 `cursor` 在既有
    /// 列表中定位切窗点合并，凭 `has_more` 设置「加载更早消息」分页态。
    #[serde(rename = "messages_state")]
    MessagesState {
        /// 快照消息投影（全量 = 整体替换语义；尾窗 = 窗口内容，时间升序）。
        messages: Vec<crate::sessions::MessageDto>,
        /// 尾窗游标：快照最旧消息的 transcript uuid（全量快照为 None）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<String>,
        /// 尾窗游标方向仍有更早轮次（全量快照为 None）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        has_more: Option<bool>,
    },
    /// 投影基线（`projection_baseline`，Phase 3；WS 订阅即发）：连接建立时各
    /// 投影的整体值快照 + 水位，断线重连 / 后加入者以 baseline 整体恢复 pill /
    /// 闸门读数；此后仅接受 `as_of_seq` 更大的 `projection_delta`（订阅先于
    /// 快照读取的缓冲窗口内，陈旧 delta 按水位丢弃防回退）。
    #[serde(rename = "projection_baseline")]
    ProjectionBaseline {
        /// 快照水位：基线折叠处的 transcript 行数。
        as_of_seq: u64,
        /// 各投影整体值（键 = ProjectionKey snake_case；无值投影为 null）。
        values: std::collections::BTreeMap<
            ava_harness::transcript::projection::ProjectionKey,
            serde_json::Value,
        >,
    },
    /// 投影增量（`projection_delta`，Phase 3；append 观察者同步广播）：单键
    /// whole-value 变更 + 水位；驱动器发布抑制——视图未变不推送。
    #[serde(rename = "projection_delta")]
    ProjectionDelta {
        /// 变更的投影键（snake_case：context_usage / turn_stats）。
        key: ava_harness::transcript::projection::ProjectionKey,
        /// delta 水位（折叠该事件后的 transcript 行数）。
        as_of_seq: u64,
        /// 变更后整体值（无值为 null）。
        value: serde_json::Value,
    },
}

/// 测试专用 wire 事件构造宏（快照测试与枚举形态的解耦点）：`wire!(TurnStart {
/// input: "hi".into(), .. })` 构造一个 [`SessionEvent`]。E2 事件统一后枚举为
/// 单一 flat 形态，各变体直构（`Message` / `MessagesState` 为 struct 变体）。
#[cfg(test)]
macro_rules! wire {
    ($variant:ident $body:tt) => { SessionEvent::$variant $body };
    (Message $payload:expr) => { SessionEvent::Message { message: $payload } };
    (MessagesState $payload:expr) => {
        SessionEvent::MessagesState { messages: $payload, cursor: None, has_more: None }
    };
}

#[cfg(test)]
#[path = "event_tests.rs"]
mod tests;
