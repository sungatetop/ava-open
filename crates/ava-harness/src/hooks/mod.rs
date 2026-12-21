//! 钩子端口。
//!
//! 钩子由宿主（上层 Agent）构造，可经闭包捕获自身状态。轮次钩子
//! （`should_stop_after_turn` / `prepare_next_turn`）接收 [`TurnSnapshot`]——
//! 完整上下文快照；
//! 以 clone 快照规避 'static future 里的借用问题。
//!
//! 契约：钩子**不得 panic**；失败时返回安全回退值（`None` / `false` / 原样转换）。
//!
//! 注入语义（零 poll 原则）：循环内**没有**「有没有新消息」的轮询。step 级
//! 插话（steering / 后台任务提醒 / 系统提醒）与轮输入（follow-up / 排队消费 /
//! 强推）全部由宿主经 [`PrepareStep`] / [`PrepareTurn`] 在确定性边界动态
//! 供给——队列唯一事实源在宿主，内核不感知队列存在。
//!
//! 子模块 [`command`] 为进程级命令钩子（HookEvent / HookRunner），经
//! `pub use command::*` 在 `hooks` 级扁平再导出（对齐收敛前 `ava_harness::hooks::X` 调用面）。

use std::sync::Arc;

use ava_providers::{
    ContentBlock, InputContentBlock, InputMessage, ReasoningEffort, Role, ToolCall,
    ToolDefinition, ToolResultContentBlock,
};
use futures_util::future::BoxFuture;

use crate::context::AgentContext;
use crate::message::{AgentMessage, AssistantMessage, ToolResultMessage};
use crate::tool::{AgentTool, AgentToolResult};

pub mod command;
mod output;

pub use command::*;

/// 必需钩子：`AgentMessage[] → LLM 请求消息[]`。
///
/// 过滤 `Custom`/UI-only 消息、归并角色形态；产物即
/// [`crate::stream::LlmRequestContext::messages`]。
pub type ConvertToLlm = Arc<dyn Fn(&[AgentMessage]) -> Vec<InputMessage> + Send + Sync>;

/// 基础 `convert_to_llm`（三宿主统一口径）：`User`/`Assistant`/`ToolResult`
/// 透传，`Custom` 过滤（审批/压缩事件改经事件通道后，再按需扩展转换规则）。
/// ToolResult 的 Image 块压平进 `ToolResultContentBlock.images`（OpenAI 线协议
/// tool 结果无图片位）；图片块顶层直出约定的文本 JSON（媒体块）在此压平——
/// 媒体载荷（内联 base64 / `local_path` 引用）抽进 images，正文替换为元数据
/// 摘要（ADR-016 D2：base64 不进消息流）。[`LoopHooks::default`] 默认使用它，
/// 一般无需自定义。
pub fn default_convert_to_llm() -> ConvertToLlm {
    Arc::new(|messages: &[AgentMessage]| {
        messages
            .iter()
            .filter_map(|m| match m {
                AgentMessage::User(u) => Some(InputMessage {
                    role: Role::User,
                    content: u.content.clone(),
                }),
                AgentMessage::Assistant(a) => Some(InputMessage {
                    role: Role::Assistant,
                    content: a
                        .content
                        .iter()
                        .map(|b| match b {
                            ContentBlock::Text { text } => {
                                InputContentBlock::Text { text: text.clone() }
                            }
                            ContentBlock::Thinking { thinking } => InputContentBlock::Thinking {
                                thinking: thinking.clone(),
                            },
                            ContentBlock::ToolUse { id, name, input } => {
                                InputContentBlock::ToolUse {
                                    id: id.clone(),
                                    name: name.clone(),
                                    input: input.clone(),
                                }
                            }
                            ContentBlock::Image { image_url } => InputContentBlock::Image {
                                image_url: image_url.clone(),
                            },
                        })
                        .collect(),
                }),
                AgentMessage::ToolResult(t) => {
                    let mut text = String::new();
                    let mut images = Vec::new();
                    for block in &t.content {
                        match block {
                            ContentBlock::Text { text: piece } => {
                                if !text.is_empty() {
                                    text.push('\n');
                                }
                                match flatten_media_json(piece, &mut images) {
                                    Some(compact) => text.push_str(&compact),
                                    None => text.push_str(piece),
                                }
                            }
                            ContentBlock::Image { image_url } => images.push(image_url.clone()),
                            _ => {}
                        }
                    }
                    Some(InputMessage {
                        role: Role::Tool,
                        content: vec![InputContentBlock::ToolResult(ToolResultContentBlock {
                            tool_use_id: t.tool_call_id.clone(),
                            content: text,
                            images,
                            is_error: t.is_error,
                        })],
                    })
                }
                _ => None,
            })
            .collect()
    })
}

/// 媒体块文本 JSON 压平（「图片块顶层直出」工具结果约定，ADR-016 D2）。
///
/// 工具把媒体结果以标准图片块 JSON 顶层直出（`{"type":"image",...}`）。请求
/// 视图中媒体载荷不进正文：
/// - 旧格式 `source.data`（内联 base64）→ 抽进 images（data URL），修复
///   base64 以 JSON 文本形态进入上下文的历史膨胀（字节口径打爆压缩阈值）；
/// - 引用式 `local_path`（ADR-016 D2）→ 引用抽进 images（请求视图经
///   `resolve_file_image_refs` 读盘还原 + 预算投影）；
///
/// 返回 `Some(精简 JSON)`（保留 width/height/original_width/original_height/
/// window 坐标契约字段与 media_type）；非图片 JSON 返回 `None`（原样保留）。
fn flatten_media_json(piece: &str, images: &mut Vec<String>) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(piece.trim()).ok()?;
    if value.get("type").and_then(serde_json::Value::as_str) != Some("image") {
        return None;
    }
    if let Some(data) = value.pointer("/source/data").and_then(serde_json::Value::as_str) {
        let media_type = value
            .pointer("/source/media_type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("image/jpeg");
        images.push(format!("data:{media_type};base64,{data}"));
    } else {
        let path = value.get("local_path").and_then(serde_json::Value::as_str)?;
        images.push(path.to_string());
    }
    let mut compact = serde_json::Map::new();
    compact.insert("type".to_string(), serde_json::Value::String("image".into()));
    for key in [
        "width",
        "height",
        "original_width",
        "original_height",
        "window",
        "media_type",
    ] {
        if let Some(v) = value.get(key) {
            compact.insert(key.to_string(), v.clone());
        }
    }
    Some(serde_json::Value::Object(compact).to_string())
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;

/// 请求前上下文变换（裁剪/压缩/注入）——策略归业务层，harness 只留端口。
pub type TransformContext = Arc<dyn Fn(Vec<AgentMessage>) -> BoxFuture<'static, Vec<AgentMessage>> + Send + Sync>;

/// 串联两个上下文变换：`inner` 先执行，`outer` 在其结果上继续（顺序敏感：
/// 压缩在内、注入在外，压缩后的视图才进入请求）。
///
/// 供宿主与门面共同使用——门面注入压缩策略时用它在宿主已挂的钩子外层组合，
/// 宿主在直调内核路径上用它把压缩挂回自己的注入组合。
pub fn compose_transform_context(inner: TransformContext, outer: TransformContext) -> TransformContext {
    Arc::new(move |messages| {
        let inner = Arc::clone(&inner);
        let outer = Arc::clone(&outer);
        Box::pin(async move { outer(inner(messages).await).await })
    })
}

/// 请求准备输入：请求构造前暴露给宿主的请求要素（对齐 dsh `prepareRequest`）。
#[derive(Clone)]
pub struct RequestPreparation {
    /// 当前解析的模型名（可含 `provider:` 前缀）。
    pub model: String,
    /// 当前 system prompt。
    pub system_prompt: Option<String>,
    /// 当前工具定义面（含中途引入的工具）。
    pub tool_definitions: Vec<ToolDefinition>,
}

/// 请求要素覆写（[`PrepareRequest`] 返回值）：字段级覆写，`None` 字段保留
/// 原值（partial-merge 风格，对齐 [`AfterToolCallResult`]）。
///
/// 生效范围：
/// - `model`：写回循环，后续请求从覆写值出发（sticky，对齐既有模型覆写语义）；
/// - `system_prompt` / `tool_definitions` / `temperature` / `reasoning_effort` /
///   `max_tokens`：仅本请求生效（请求草稿覆写，不回写上下文——单次请求期间
///   视图零变更不变量不动）。`tool_definitions` 覆写只影响下发模型的可见面，
///   工具执行仍按 `context.tools` 实例查找——预期用于工具面收缩/白名单过滤；
///   注入无实例支撑的定义会在执行期得到工具未找到的结果。参数面覆写由宿主
///   槽驱动：槽偏离才产出覆写，槽值稳定期间每请求持续产出（等效
///   sticky-until-change，槽回退即自然撤销）。
#[derive(Debug, Clone, Default)]
pub struct RequestOverride {
    /// 模型覆写（sticky 写回循环）。
    pub model: Option<String>,
    /// system prompt 覆写（仅本请求生效）。
    pub system_prompt: Option<String>,
    /// 工具定义面覆写（仅本请求生效，预期收缩/过滤）。
    pub tool_definitions: Option<Vec<ToolDefinition>>,
    /// 温度覆写（仅本请求生效；槽驱动，`None` 保留装配值）。
    pub temperature: Option<f32>,
    /// 推理力度覆写（仅本请求生效；槽驱动，`None` 保留装配值）。
    pub reasoning_effort: Option<ReasoningEffort>,
    /// 输出 token 上限覆写（仅本请求生效；槽驱动，`None` 保留装配值）。
    pub max_tokens: Option<u32>,
}

/// 请求准备钩子：每请求一次（step 注入公告后、请求构造前）。宿主在此刷新
/// 请求上下文缓存（压缩影子请求前缀）、登记 request/context（窗口契约挂点）；
/// 返回 [`RequestOverride`] 字段级覆写请求要素（`None` = 全保留，`None` 字段
/// = 该项保留原值）。
pub type PrepareRequest =
    Arc<dyn Fn(RequestPreparation) -> BoxFuture<'static, Option<RequestOverride>> + Send + Sync>;

/// step 注入上下文：供宿主定位注入坐标系与序号。
#[derive(Debug, Clone, Copy)]
pub struct StepCtx {
    /// 注入落位的全史 seq 坐标（当前 `context.messages.len()`，slot replace
    /// 语义的登记基准）。
    pub next_seq: u64,
    /// 当前 turn 序号（仅计数）。
    pub turn: u32,
    /// 当前 step 序号（仅计数）。
    pub step: u32,
}

/// step 级插话注入：每步 preStep（StepStart 后、公告前）调用一次，宿主返回
/// 本步要注入的消息批次（steering / 后台任务提醒 / 系统提醒等——来源与
/// 优先级由宿主组合，内核不区分）。返回空批次 = 本步无注入。
///
/// 产物由 runner 在 StepStart 后公告落盘（确定性边界），随后进入本次请求。
pub type PrepareStep = Arc<dyn Fn(StepCtx) -> BoxFuture<'static, Vec<AgentMessage>> + Send + Sync>;

/// 轮输入供给：turn 边界（`prepare_next_turn` / `should_stop_after_turn`
/// 之后）调用一次，宿主返回下一轮的输入消息（follow-up / 排队消费 / 强推
/// ——队列事实源在宿主）。**返回空批次即 run 收口**（无工作即散场）。
///
/// 产物由 runner 在下一轮 `TurnStart` 前公告落盘（轮输入先于一切 step 注入）。
pub type PrepareTurn = Arc<dyn Fn() -> BoxFuture<'static, Vec<AgentMessage>> + Send + Sync>;

/// 轮次快照：`turn_end` 后可供 `should_stop_after_turn` / `prepare_next_turn`
/// 判定。携带完整上下文快照与本 run 累计新消息。
#[derive(Clone)]
pub struct TurnSnapshot {
    pub assistant_message: Arc<AssistantMessage>,
    pub tool_results: Vec<ToolResultMessage>,
    /// 当前上下文快照（clone；`AgentContext` 为浅拷贝克隆，每轮一次成本可接受）。
    pub context: AgentContext,
    /// 本次 run 累计新消息。
    pub new_messages: Vec<AgentMessage>,
}

/// 工具调用请求（`before_tool_call` 输入）。
#[derive(Clone)]
pub struct BeforeToolCallInput {
    pub assistant_message: Arc<AssistantMessage>,
    pub tool_call: ToolCall,
}

/// `before_tool_call` 返回：`block = true` 时阻止执行（工具结果为错误，
/// `reason` 为给模型的说明；`terminate` 透传到结果参与整批终止判定）。
#[derive(Debug, Clone, Default)]
pub struct BeforeToolCallResult {
    pub block: bool,
    pub reason: Option<String>,
    pub terminate: bool,
}

pub type BeforeToolCall =
    Arc<dyn Fn(BeforeToolCallInput) -> BoxFuture<'static, Option<BeforeToolCallResult>> + Send + Sync>;

/// `after_tool_call` 输入：执行后、事件落定前。
#[derive(Clone)]
pub struct AfterToolCallInput {
    pub assistant_message: Arc<AssistantMessage>,
    pub tool_call: ToolCall,
    pub result: AgentToolResult,
    pub is_error: bool,
}

/// 字段级覆写：`None` 字段保留原值（Rust 无 partial merge 语法糖，显式 Option）。
#[derive(Debug, Clone, Default)]
pub struct AfterToolCallResult {
    pub content: Option<Vec<ContentBlock>>,
    pub details: Option<serde_json::Value>,
    pub is_error: Option<bool>,
    pub terminate: Option<bool>,
}

pub type AfterToolCall =
    Arc<dyn Fn(AfterToolCallInput) -> BoxFuture<'static, Option<AfterToolCallResult>> + Send + Sync>;

/// 优雅停止判定：`turn_end` 后、下一次 LLM 调用前。
pub type ShouldStopAfterTurn = Arc<dyn Fn(TurnSnapshot) -> BoxFuture<'static, bool> + Send + Sync>;

/// 轮间更新：整体换上下文（含 tools/
/// system_prompt/messages）与换模型；`None` 字段保留原值。
#[derive(Debug, Clone, Default)]
pub struct NextTurn {
    /// 整体替换上下文；`None` 保留当前上下文。
    pub context: Option<AgentContext>,
    pub model: Option<String>,
}

/// 轮间替换配置（换上下文/换模型等）。
pub type PrepareNextTurn = Arc<dyn Fn(TurnSnapshot) -> BoxFuture<'static, Option<NextTurn>> + Send + Sync>;

/// run 边界上下文：resident 空闲边界（driver 挂起等投递前）或单次 run 收口，
/// 即每次 [`crate::event::AgentEvent::AgentEnd`] 发射时刻。
#[derive(Debug, Clone)]
pub struct RunBoundary {
    /// 本次 run 的收口原因。
    pub reason: crate::event::TurnReason,
}

/// run 边界回调（AgentEnd 发射后、driver 挂起/散场前）：宿主 per-run
/// 清理/触发挂点（busy 清位、自愈压缩、记忆触发、force 投递等）。常驻循环
/// 下每空闲边界 = 一个 run 边界；编排职责留在宿主，内核只提供确定性挂点。
pub type RunBoundaryHook = Arc<dyn Fn(RunBoundary) -> BoxFuture<'static, ()> + Send + Sync>;

/// 解析 `added_tool_names` → 工具实例（仅注册表内名字
/// 生效，未知名忽略）；由宿主实现并按当前装配门控过滤。
pub type ResolveAddedTools = Arc<dyn Fn(&[String]) -> Vec<Arc<dyn AgentTool>> + Send + Sync>;

/// 钩子集。除 `convert_to_llm`（必需）外均可选。
#[derive(Clone)]
pub struct LoopHooks {
    pub convert_to_llm: ConvertToLlm,
    /// 请求前上下文变换（压缩管线挂载点）。
    pub transform_context: Option<TransformContext>,
    pub prepare_request: Option<PrepareRequest>,
    /// step 级插话注入（每步 preStep，宿主供给）。
    pub prepare_step: Option<PrepareStep>,
    /// 轮输入供给（turn 边界，返回空即 run 收口）。
    pub prepare_turn: Option<PrepareTurn>,
    pub before_tool_call: Option<BeforeToolCall>,
    pub after_tool_call: Option<AfterToolCall>,
    pub should_stop_after_turn: Option<ShouldStopAfterTurn>,
    pub prepare_next_turn: Option<PrepareNextTurn>,
    pub resolve_added_tools: Option<ResolveAddedTools>,
    /// 轮内排队消息端口：内核每 step 前 [`crate::inbox::Inbox::claim`]、轮尾
    /// [`crate::inbox::Inbox::drain`] 续命、turn 边界
    /// [`crate::inbox::Inbox::claim_next_turn`]；`None` = 无队列端口（纯钩子
    /// 供给，插话不延续 turn 的现行为）。队列事实源仍在宿主，内核只经端口
    /// 在确定性边界批量取走（对齐 dsh inbox / ava-core D-022）。
    pub inbox: Option<Arc<dyn crate::inbox::Inbox>>,
    /// run 边界回调（每次 AgentEnd 发射后）：宿主 per-run 清理/触发挂点。
    pub on_run_boundary: Option<RunBoundaryHook>,
}

impl LoopHooks {
    /// 空钩子集：仅必需的 `convert_to_llm` 用默认转换器 [`default_convert_to_llm`]，
    /// 其余宿主按需覆盖（装配样板基座，`LoopConfig::new` 与 agent_runtime 门面的
    /// 宿主装配共用）。
    pub fn new(convert_to_llm: ConvertToLlm) -> Self {
        Self {
            convert_to_llm,
            transform_context: None,
            prepare_request: None,
            prepare_step: None,
            prepare_turn: None,
            before_tool_call: None,
            after_tool_call: None,
            should_stop_after_turn: None,
            prepare_next_turn: None,
            resolve_added_tools: None,
            inbox: None,
            on_run_boundary: None,
        }
    }
}

impl Default for LoopHooks {
    /// 全默认钩子集：`convert_to_llm` 用 [`default_convert_to_llm`]，其余 `None`。
    /// 一般场景直接用此默认（无需自定义转换器）；需要审批/压缩等钩子时
    /// 在其上覆盖对应字段。
    fn default() -> Self {
        Self::new(default_convert_to_llm())
    }
}
