//! 线协议无关的请求/响应类型。跨 crate 仅以 serde_json 交换。

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

/// 消息角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
    System,
    Tool,
}

/// 输入内容块。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputContentBlock {
    Text { text: String },
    /// 思考内容块（assistant 消息中的 thinking 单独成块）。
    Thinking { thinking: String },
    /// 图片附件（data URL，`data:image/...;base64,...`）。
    Image { image_url: String },
    /// 视频附件（DashScope 多模态：公网 URL 或 `data:video/mp4;base64,...`）。
    Video { video_url: String },
    /// 文件附件（data URL，如 `data:application/pdf;base64,...`）。
    File { name: String, file_data: String },
    ToolUse { id: String, name: String, input: serde_json::Value },
    ToolResult(ToolResultContentBlock),
}

/// 工具结果块。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResultContentBlock {
    pub tool_use_id: String,
    pub content: String,
    /// 工具结果附带的图片（data URL，`data:image/...;base64,...`），供多模态模型查看。
    #[serde(default)]
    pub images: Vec<String>,
    #[serde(default)]
    pub is_error: bool,
}

/// 输入消息。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputMessage {
    pub role: Role,
    pub content: Vec<InputContentBlock>,
}

impl InputMessage {
    pub fn user_text(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: vec![InputContentBlock::Text { text: text.into() }],
        }
    }
}

/// 请求侧净化：剔除历史中 provider 无法接受的畸形 tool 调用与孤儿结果。
///
/// 背景：模型偶发输出空 tool call（id/name 为空、无参数），引擎会将其连同
/// "unknown tool" 结果一并落盘；重放历史时 provider 会因格式非法拒绝整个请求
/// （如 DashScope 400 `function.arguments must be in JSON format`），会话被永久卡死。
/// 会话记录保持原样（落盘权威），仅在构建请求时净化：
/// - `ToolUse`：id/name 为空 → 剔除；`input` 非 object → 修复为 `{}`（保住配对）。
/// - `ToolResult`：`tool_use_id` 为空或不在任何被保留的 `ToolUse` 内 → 剔除（孤儿结果）。
/// - 缺口闭合：被保留的 `ToolUse` 若无对应 `ToolResult`（中断/恢复产物）→
///   其后补合成 error 结果，防 OpenAI 系 400（insufficient tool messages）。
/// - 净化后内容为空的消息整体剔除（空 assistant/tool 消息同样非法）。
pub(crate) fn sanitize_for_request(messages: &[InputMessage]) -> Vec<InputMessage> {
    let mut retained_ids: HashSet<&str> = HashSet::new();
    // 第一遍：保留合法 ToolUse 并修复 input，收集存活 id。
    let mut cleaned: Vec<InputMessage> = messages
        .iter()
        .map(|m| InputMessage {
            role: m.role,
            content: m
                .content
                .iter()
                .filter_map(|b| match b {
                    InputContentBlock::ToolUse { id, name, input } => {
                        if id.is_empty() || name.is_empty() {
                            return None;
                        }
                        retained_ids.insert(id.as_str());
                        Some(InputContentBlock::ToolUse {
                            id: id.clone(),
                            name: name.clone(),
                            input: if input.is_object() {
                                input.clone()
                            } else {
                                serde_json::json!({})
                            },
                        })
                    }
                    other => Some(other.clone()),
                })
                .collect(),
        })
        .collect();
    // 第二遍：剔除孤儿/空 id 的 tool 结果，以及净化后内容为空的消息。
    cleaned.retain_mut(|m| {
        m.content.retain(|b| match b {
            InputContentBlock::ToolResult(r) => {
                !r.tool_use_id.is_empty() && retained_ids.contains(r.tool_use_id.as_str())
            }
            _ => true,
        });
        !m.content.is_empty()
    });
    // 第三遍：闭合缺口——保留的 ToolUse 若缺失对应 ToolResult（进程中断于结果
    // 落盘前、恢复/边界折叠等产物），在其所在消息后补合成 error 结果。否则
    // OpenAI 系 provider 直接 400（「An assistant message with 'tool_calls' must
    // be followed by tool messages responding to each 'tool_call_id'」），run 必失败。
    let mut answered: HashSet<&str> = HashSet::new();
    for message in &cleaned {
        for block in &message.content {
            if let InputContentBlock::ToolResult(r) = block {
                answered.insert(r.tool_use_id.as_str());
            }
        }
    }
    let missings: Vec<Vec<String>> = cleaned
        .iter()
        .map(|message| {
            message
                .content
                .iter()
                .filter_map(|b| match b {
                    InputContentBlock::ToolUse { id, .. } if !answered.contains(id.as_str()) => Some(id.clone()),
                    _ => None,
                })
                .collect()
        })
        .collect();
    let mut repaired: Vec<InputMessage> = Vec::with_capacity(cleaned.len());
    for (message, missing) in cleaned.into_iter().zip(missings) {
        repaired.push(message);
        repaired.extend(missing.into_iter().map(|id| InputMessage {
            role: Role::Tool,
            content: vec![InputContentBlock::ToolResult(ToolResultContentBlock {
                tool_use_id: id,
                content: "Tool result was lost due to an interruption. Re-issue the tool call if still needed."
                    .into(),
                images: Vec::new(),
                is_error: true,
            })],
        }));
    }
    repaired
}

/// 一轮用户输入 — 字符串或多内容块列表（content-parts）。
///
/// - `Text`：纯文本（历史调用方直接传字符串的兼容路径）。
/// - `Blocks`：内容块列表（文本 + 图片/文件附件），允许携带附件进入引擎。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UserInput {
    Text(String),
    Blocks(Vec<InputContentBlock>),
}

impl From<String> for UserInput {
    fn from(s: String) -> Self {
        UserInput::Text(s)
    }
}

impl From<&str> for UserInput {
    fn from(s: &str) -> Self {
        UserInput::Text(s.to_string())
    }
}

impl UserInput {
    /// 文本视图：`Text` 原样返回；`Blocks` 仅取其中的文本块拼接（供记忆召回/标题等文本用途）。
    pub fn text(&self) -> String {
        match self {
            UserInput::Text(t) => t.clone(),
            UserInput::Blocks(blocks) => blocks
                .iter()
                .filter_map(|b| match b {
                    InputContentBlock::Text { text } => Some(text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }

    /// 内容块视图：`Text` 转为单个文本块；`Blocks` 原样返回。
    pub fn into_blocks(self) -> Vec<InputContentBlock> {
        match self {
            UserInput::Text(t) => vec![InputContentBlock::Text { text: t }],
            UserInput::Blocks(blocks) => blocks,
        }
    }
}

/// 工具定义。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub input_schema: serde_json::Value,
}

/// 工具调用。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
}

/// 输出内容块。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text { text: String },
    /// 思考内容块（模型返回的 thinking 单独成块）。
    Thinking { thinking: String },
    /// 图片内容块（data URL）。模型输出侧不产生；工具结果以图片块承载
    /// 截图等附件，经 convert_to_llm 压平进 `ToolResultContentBlock.images`。
    Image { image_url: String },
    ToolUse { id: String, name: String, input: serde_json::Value },
}

/// 用量。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    /// 新鲜的（未缓存）输入 token。
    pub input_tokens: u32,
    pub output_tokens: u32,
    /// 命中的缓存输入 token（cache read）。
    #[serde(default)]
    pub cache_read: u32,
    /// 写入缓存的 token（cache write，Anthropic）。
    #[serde(default)]
    pub cache_write: u32,
}

impl Usage {
    /// 提示侧总占用（真正占据上下文窗口的部分）。
    pub fn context_tokens(&self) -> u32 {
        self.input_tokens + self.cache_read + self.cache_write
    }
}

/// 一次请求。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageRequest {
    pub model: String,
    pub max_tokens: u32,
    pub messages: Vec<InputMessage>,
    pub system: Option<String>,
    pub tools: Option<Vec<ToolDefinition>>,
    pub tool_choice: Option<String>,
    pub stream: bool,
    /// 流式 usage 回传开关（对齐 dsh `streamOptions.includeUsage` 的 per-route
    /// 兼容性声明）：OpenAI 兼容约定流式须发送 `stream_options.include_usage`
    /// 才能拿到 prompt 侧 token；部分网关不认该字段会 400，按路由关闭。
    /// 缺省 true（serde / `Default` 同步）——现行为全量发送。
    #[serde(default = "default_stream_usage")]
    pub stream_usage: bool,
    /// 采样温度（可选，按 provider 能力决定是否下发）。
    pub temperature: Option<f32>,
    /// 核采样（nucleus sampling）阈值；`None` 不下发，由网关取模型默认。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f32>,
    /// Top-K 采样；`None` 不下发（OpenAI 官方不支持，DashScope/Gemini 等支持）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_k: Option<u32>,
    /// 思考模式开关（对齐 DeepSeek 的 `{"thinking":{"type":"enabled/disabled"}}`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingConfig>,
    /// 思考强度（对齐 DeepSeek/OpenAI `reasoning_effort` 与 dsh 档位枚举）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    /// 模型级推理档位声明（对齐 dsh `reasoningEfforts` / OpenRouter 归一层）：
    /// key = 抽象档位，value = 该档位的线协议拼写。`None` = 枚举名即线协议值
    /// （官方 API 命名一致时无需配置）；`Some(map)` = 仅声明的档位可用，按映射
    /// 值下发，未声明档位渲染期 fail-loud。off 不进映射（`Off` 特判关思考）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_efforts: Option<BTreeMap<ReasoningEffort, String>>,
    /// 思考开关的线协议形态（per-route 声明，ADR-001）：同一语义（开/关思考）
    /// 在不同网关要写成不同 JSON。`None` 等价 [`ThinkingFormat::DeepSeek`]
    /// （改动前行为，零回归）。一个请求只下发一种形态。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_format: Option<ThinkingFormat>,
    /// 思考设置是否为调用方硬要求：`true` 表示路由不支持时必须 fail-loud
    /// （用户显式选择档位）；`false` 表示「能关则关，关不掉不报错」（内部调用方
    /// 如 AI 审核器——审核失败转人工卡，与「减少打扰」初衷相悖）。
    #[serde(default)]
    pub thinking_required: bool,
    /// 输出格式约束（对齐 OpenAI `response_format`，用于 JSON schema 硬约束）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_format: Option<ResponseFormat>,
    /// 压缩影子请求标记（E3，对齐 dsh `x-deepseek-harness-compact` 归因头）：
    /// 仅压缩器影子调用置位，provider 层据此附带 `x-ava-compact: 1` 请求头，
    /// 供服务端日志/计量归因。纯进程内元数据，不进线协议请求体。
    #[serde(default, skip_serializing)]
    pub compaction: bool,
}

/// 输出格式约束（对齐 OpenAI `response_format`）。
///
/// 仅当 provider 支持结构化输出时下发；不支持时调用方应回退纯文本提示约束。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponseFormat {
    /// 强制 JSON 对象输出（无 schema，如 `{"type":"json_object"}`）。
    JsonObject,
    /// JSON Schema 硬约束（`{"type":"json_schema","json_schema":{...}}`）。
    JsonSchema { schema: serde_json::Value },
}

/// 思考模式配置（DeepSeek V4 等）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThinkingConfig {
    #[serde(rename = "type")]
    pub kind: ThinkingKind,
}

/// 思考开关取值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThinkingKind {
    Enabled,
    Disabled,
}

/// 思考开关的线协议形态（per-route 声明，ADR-001）。
///
/// 同一语义（开/关思考）在不同网关要写成不同 JSON，实测（vllm-0.30 /
/// Qwen3.8-27B）：`chat_template_kwargs.enable_thinking=false` 生效（551ms），
/// 而 `thinking.type=disabled` 与顶层 `enable_thinking=false` 均被忽略（~2.9s
/// 仍在思考）。渲染层按本枚举分派，**不允许一个请求同时下发多种形态**：
/// 严格网关（OpenAI 官方、火山 Ark）对未知字段直接 400。
///
/// 缺省 [`ThinkingFormat::DeepSeek`] 保持既有行为（零回归）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ThinkingFormat {
    /// `thinking: {"type": "enabled" | "disabled"}`（DeepSeek 官方、zai 家族）
    #[default]
    #[serde(rename = "deepseek")]
    DeepSeek,
    /// 顶层 `enable_thinking: bool`（DashScope 兼容模式）
    #[serde(rename = "qwen")]
    Qwen,
    /// `chat_template_kwargs: {"enable_thinking": bool}`（vLLM / 自托管）
    #[serde(rename = "qwen_chat_template")]
    QwenChatTemplate,
    /// 不下发任何开关字段；显式要求关思考时 fail-loud
    #[serde(rename = "unsupported")]
    Unsupported,
}

/// 思考强度（对齐 DeepSeek/OpenAI `reasoning_effort` 与 dsh 档位枚举）。
///
/// 统一抽象档位集（对齐 dsh `ModelThinkingLevel` 与 OpenRouter 归一层；
/// 不含 `minimal`——业界均视其为 `low` 近似）：`Off/Low/Medium/High/Xhigh/Max`。
///
/// `Off` 表示**显式关闭**思考（渲染为关思考，见各 adapter）；`None`（字段缺省）
/// 表示不干预、跟随模型默认——二者语义不同。档位到线协议值的映射由
/// [`MessageRequest::reasoning_efforts`] 声明（缺省 = 枚举名透传）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningEffort {
    Off,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl ReasoningEffort {
    /// 线协议字符串（`off` / `low` / `medium` / `high` / `xhigh` / `max`）。
    pub fn as_str(self) -> &'static str {
        match self {
            ReasoningEffort::Off => "off",
            ReasoningEffort::Low => "low",
            ReasoningEffort::Medium => "medium",
            ReasoningEffort::High => "high",
            ReasoningEffort::Xhigh => "xhigh",
            ReasoningEffort::Max => "max",
        }
    }

    /// 是否为要求思考的档位（非 `Off`）。
    pub fn requires_thinking(self) -> bool {
        !matches!(self, ReasoningEffort::Off)
    }
}

impl Default for MessageRequest {
    fn default() -> Self {
        Self {
            model: String::new(),
            max_tokens: 4096,
            messages: Vec::new(),
            system: None,
            tools: None,
            tool_choice: None,
            stream: false,
            stream_usage: true,
            temperature: None,
            top_p: None,
            top_k: None,
            thinking: None,
            reasoning_effort: None,
            reasoning_efforts: None,
            thinking_format: None,
            thinking_required: false,
            response_format: None,
            compaction: false,
        }
    }
}

/// `stream_usage` serde 缺省值（缺字段 = 发送，与 `Default` 一致）。
fn default_stream_usage() -> bool {
    true
}

impl MessageRequest {
    /// 返回一份 `stream=true` 的副本。
    pub fn with_streaming(&self) -> Self {
        let mut request = self.clone();
        request.stream = true;
        request
    }

    /// 剥掉 `provider:` 前缀后的裸模型名。
    ///
    /// 例如 `"ZHIPU:GLM-5.3"` → `"GLM-5.3"`；无冒号前缀时原样返回。
    /// 仅在第一个冒号处切分，避免模型名内含冒号时误切（对齐 router.rs `split_once(':')`）。
    pub fn bare_model(&self) -> &str {
        self.model
            .split_once(':')
            .map(|(_, m)| m)
            .unwrap_or(self.model.as_str())
    }

    /// 思考配置一致性校验（对齐 dsh fail-loud 契约）：显式关闭思考时不得
    /// 同时要求思考档位。渲染请求体前由各 adapter 调用。
    ///
    /// 另有 ADR-001 D5：路由声明 [`ThinkingFormat::Unsupported`] 时，若调用方
    /// 硬要求思考设置（`thinking_required`）且确实带上了思考字段/档位 → fail-loud；
    /// `thinking_required=false`（内部调用方）则静默放弃，不阻断请求。
    pub fn validate_thinking(&self) -> Result<(), String> {
        if matches!(self.thinking, Some(ThinkingConfig { kind: ThinkingKind::Disabled }))
            && self.reasoning_effort.is_some_and(ReasoningEffort::requires_thinking)
        {
            return Err(format!(
                "thinking=disabled 与 reasoning_effort={} 冲突",
                self.reasoning_effort.unwrap_or(ReasoningEffort::Off).as_str()
            ));
        }
        let has_thinking_setting = self.thinking.is_some() || self.reasoning_effort.is_some();
        if self.thinking_required
            && has_thinking_setting
            && matches!(self.thinking_format, Some(ThinkingFormat::Unsupported))
        {
            return Err(
                "该路由不支持下发思考开关（thinking_format=unsupported）：\
                 请改用其他模型或移除思考设置"
                    .to_string(),
            );
        }
        Ok(())
    }

    /// 本请求是否要下发思考开关字段，以及开关取值：`None` 不下发。
    ///
    /// 取值来源优先级（对齐 dsh：off 单档位同时驱动开关）：`reasoning_effort`
    /// 的 `Off` → 关闭、非 `Off` 档位 → 开启；否则取 `thinking.kind`。
    /// 仅在 `thinking_format != Unsupported` 时有意义（调用方先判形态）。
    pub fn thinking_switch(&self) -> Option<bool> {
        match self.reasoning_effort {
            Some(ReasoningEffort::Off) => Some(false),
            Some(_) => Some(true),
            None => self
                .thinking
                .as_ref()
                .map(|t| t.kind == ThinkingKind::Enabled),
        }
    }
}

/// 解析 data URL（`data:<mime>;base64,<data>`），返回 `(mime, base64_data)`。
/// 非 data URL 返回 `None`（调用方做降级占位）。
pub fn parse_data_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let mime = meta.split(';').next().unwrap_or("").to_string();
    if mime.is_empty() {
        return None;
    }
    Some((mime, data.to_string()))
}

/// 解码文本类附件 content：mime 为 `text/*` 时解出 UTF-8 正文。
///
/// 旧会话历史中可能存在内联的 `data:text/plain;base64` File 块；适配器据此
/// 将其内联为文本块（OpenAI chat completions 协议无 `file` content part）。
/// 当前组装层对文档类附件只发 `file://<绝对路径>` 引用（见
/// [`file_attachment_note`]）。非 data URL、非 `text/*` mime 或非 UTF-8
/// 内容返回 `None`（保留各适配器原有行为）。
pub fn data_url_text(file_data: &str) -> Option<String> {
    let (mime, data) = parse_data_url(file_data)?;
    if !mime.starts_with("text/") {
        return None;
    }
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data.trim()).ok()?;
    String::from_utf8(bytes).ok()
}

/// 解析 `file://<绝对路径>` 附件引用（组装层文档类附件的引用化形态，对齐
/// dsh：内容不随请求内联，由模型经文件读取工具按需获取）。非该形态返回
/// `None`。
pub fn file_reference_path(file_data: &str) -> Option<&str> {
    file_data.strip_prefix("file://").filter(|p| !p.is_empty())
}

/// File 附件在无法内联（无 `text/*` data URL）时的最小事实性注记：
/// `file://` 引用仅呈现「附件名 + 绝对路径」，其余（历史二进制 data URL）
/// 说明无路径可用。不指导模型使用任何具体工具，由其自行判断如何处理。
pub fn file_attachment_note(name: &str, file_data: &str) -> String {
    match file_reference_path(file_data) {
        Some(path) => format!("[附件 {name}]：{path}"),
        None => format!("[附件 {name}]：二进制附件，无可用路径"),
    }
}

/// 输出消息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageResponse {
    pub model: String,
    pub content: Vec<ContentBlock>,
    pub usage: Usage,
    pub stop_reason: Option<String>,
    pub request_id: Option<String>,
}

impl MessageResponse {
    /// 拼接所有文本块。
    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("")
    }

    /// 收集所有工具调用。
    pub fn tool_calls(&self) -> Vec<ToolCall> {
        self.content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::ToolUse { id, name, input } => Some(ToolCall {
                    id: id.clone(),
                    name: name.clone(),
                    arguments: input.clone(),
                }),
                _ => None,
            })
            .collect()
    }
}

/// 流式内容增量。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ContentBlockDelta {
    TextDelta { text: String },
    /// 思考内容增量（reasoning 单独流式输出）。
    ThinkingDelta { thinking: String },
    InputJsonDelta { partial_json: String },
}

/// 流式事件。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum StreamEvent {
    MessageStart,
    ContentBlockStart { index: usize, block: ContentBlock },
    ContentBlockDelta { index: usize, delta: ContentBlockDelta },
    ContentBlockStop { index: usize },
    MessageDelta { usage: Option<Usage>, stop_reason: Option<String> },
    MessageStop,
    Error { message: String },
    /// 流级重试开始（传输层合成事件，非服务端产出）：原尝试已发射的部分增量
    /// 作废，消费方应重置累积状态；下一请求将完整重建重发（对齐 dsh
    /// `llm/retry-started`）。
    Retrying { attempt: u32, max_retries: u32, delay_ms: u64, reason: String },
}

#[cfg(test)]
#[path = "types_tests.rs"]
mod tests;
