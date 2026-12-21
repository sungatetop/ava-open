//! 摘要压缩器 — `Compactor` 的 Provider 实现与测试桩。
//!
//! 把长对话历史渲染成文本交给模型生成摘要，供压缩管线折叠旧消息释放上下文窗口。

use std::sync::Arc;

use ava_providers::provider::Provider;
use ava_providers::types::{
    ContentBlock, InputContentBlock, InputMessage, MessageRequest, Role, ThinkingConfig,
    ThinkingKind,
};
use futures_util::future::BoxFuture;
use tracing::Instrument;

use crate::message::AgentMessage;

use super::prompt::{format_compact_summary, get_compact_instruction};
use super::reactive::parse_input_limit_from_error;
use super::tokens::{
    approx_message_tokens, estimate_overhead, get_context_window, SUMMARY_REQUEST_SAFETY_TOKENS,
};
use super::{CompactionRequestContext, Compactor, MetricsSink};

/// 基于 Provider 的摘要压缩器。
///
/// 将影子区间消息经路由请求同源 `convert` 原样重放，压缩指令作为末尾 user
/// 消息追加——辅助调用与上次路由请求共享 system + tools + 消息前缀，命中
/// provider KV cache。`max_output_tokens` 控制摘要长度。
pub struct ProviderSummarizer {
    provider: Arc<dyn Provider>,
    model: String,
    max_output_tokens: u32,
    metrics: MetricsSink,
}

impl ProviderSummarizer {
    pub fn new(provider: Arc<dyn Provider>, model: impl Into<String>) -> Self {
        // 8192：1024 的小预算下思考型模型（如 DeepSeek-V4 默认开思考）会把预算
        // 全部耗在 reasoning 上返回空 content，导致压缩摘要恒为空。
        Self {
            provider,
            model: model.into(),
            max_output_tokens: 8192,
            metrics: MetricsSink::default(),
        }
    }

    pub fn with_max_output_tokens(mut self, max: u32) -> Self {
        self.max_output_tokens = max;
        self
    }

    /// 注入 metrics 端口（阶段 C2 下沉）：harness 不依赖 ava-telemetry，
    /// 宿主经此记录压缩器调用失败 / 用量。
    pub fn with_metrics(mut self, metrics: MetricsSink) -> Self {
        self.metrics = metrics;
        self
    }

    /// 摘要请求输入预算（token）：标称窗口 − 输出预算 − 安全余量。
    ///
    /// 预算不变量：摘要请求 = 重放区间 + 指令 + 输出预算 ≤ 标称窗口。
    fn input_budget(&self, window: u32) -> u32 {
        window
            .saturating_sub(self.max_output_tokens)
            .saturating_sub(SUMMARY_REQUEST_SAFETY_TOKENS)
    }
}

/// 按预算圈定重放区间起点：自尾向头累加消息价，装不下即停；起点不得为
/// tool result（其配对的 tool_use 已被裁掉，供应商会拒收孤立结果）。
///
/// 至少保留最新一条：单条消息自身超预算时无从裁剪（硬裁文本会破坏
/// tool_use/tool_result 配对），交由供应商定夺——失败由上层熔断节流。
fn fit_start(messages: &[AgentMessage], overhead: u32, budget: u32) -> usize {
    let mut total = overhead;
    let mut start = messages.len();
    for i in (0..messages.len()).rev() {
        let cost = approx_message_tokens(&messages[i]);
        if total.saturating_add(cost) > budget {
            break;
        }
        total = total.saturating_add(cost);
        start = i;
    }
    if start == messages.len() && !messages.is_empty() {
        start = messages.len() - 1;
    }
    while start < messages.len() && matches!(messages[start], AgentMessage::ToolResult(_)) {
        start += 1;
    }
    start
}

/// 收集一条消息中的全部文本块（仅 Text；Custom 消息不进摘要视图）。
fn text_blocks(m: &AgentMessage) -> Vec<&str> {
    match m {
        AgentMessage::User(u) => u
            .content
            .iter()
            .filter_map(|b| match b {
                InputContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect(),
        AgentMessage::Assistant(a) => a
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect(),
        AgentMessage::ToolResult(tr) => tr
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect(),
        // `#[non_exhaustive]` 外部枚举需通配分支；Custom 为应用私有消息。
        _ => Vec::new(),
    }
}

/// 把消息历史渲染成纯文本（`<role>` 文本段，仅取文本块；空段跳过）。
/// 现仅用于「无文本内容」短路判定与测试（请求组装走原样重放）。
fn render(messages: &[AgentMessage]) -> String {
    let mut out = String::new();
    for m in messages {
        let role = match m {
            AgentMessage::User(_) => "user",
            AgentMessage::Assistant(_) => "assistant",
            AgentMessage::ToolResult(_) => "tool",
            // `#[non_exhaustive]` 外部枚举需通配分支；Custom 为应用私有消息。
            _ => continue,
        };
        let mut text = String::new();
        for t in text_blocks(m) {
            text.push_str(t);
            text.push('\n');
        }
        if !text.trim().is_empty() {
            out.push_str(&format!("<{role}>\n{text}</{role}>\n"));
        }
    }
    out
}

impl Compactor for ProviderSummarizer {
    fn compact(
        &self,
        messages: &[AgentMessage],
        ctx: &CompactionRequestContext,
    ) -> BoxFuture<'_, Option<String>> {
        // 复制进 future（请求视图快照 + 原请求快照），返回值不借用入参。
        let messages = messages.to_vec();
        let ctx = ctx.clone();
        Box::pin(async move {
            // 无文本内容短路：不发起模型调用（render 仅作判定，请求走原样重放）。
            if render(&messages).trim().is_empty() {
                return None;
            }
            // 预算不变量（dsh 对齐，死锁修复）：摘要请求 = 重放区间 + 压缩指令 +
            // 输出预算，必须落在标称窗口内。字符启发式（宁高估勿低估）不保证
            // 精确，故先按预算圈定可重放的最小区间——会话越接近窗口上限，
            // 整窗重放越必然 400（实测 253,953 input + 8,192 output > 262,144，
            // 造成「越需要压缩越压不动」的死锁）。裁剪自最旧端发生：被折区间
            // 的早期内容是摘要价值最低的部分。
            let instruction = get_compact_instruction(None);
            let tools_bytes = serde_json::to_string(&ctx.tools).map_or(0, |s| s.len());
            let overhead = estimate_overhead(ctx.system.as_deref().unwrap_or_default(), tools_bytes)
                .saturating_add(crate::meter::estimate_text_tokens(&instruction));
            let window = get_context_window(&self.model);
            let mut start = fit_start(&messages, overhead, self.input_budget(window));
            if start > 0 {
                tracing::warn!(
                    dropped = start,
                    total = messages.len(),
                    budget = self.input_budget(window),
                    model = %self.model,
                    "摘要输入超预算：裁剪最旧消息后重放"
                );
            }
            // 最多两轮：首轮按本地估算预算，供应商仍报上下文超限时按报错中
            // 的真值输入上限再收缩一次（估算偏差的硬防线）。
            for _attempt in 0..2u32 {
                if start >= messages.len() {
                    // 预算连一条消息都装不下：放弃（fail-closed，交由熔断节流）。
                    tracing::warn!(model = %self.model, "摘要输入预算不足以容纳任何消息");
                    return None;
                }
                // 前缀复用：影子区间经路由请求同源 convert 原样重放（多消息形态与
                // 路由请求逐字节一致），压缩指令作为末尾 user 消息追加——与上次
                // 路由请求构成真前缀，命中 provider KV cache（dsh 同款设计）。
                let mut req_messages = (ctx.convert)(&messages[start..]);
                req_messages.push(InputMessage {
                    role: Role::User,
                    content: vec![InputContentBlock::Text { text: instruction.clone() }],
                });

                let request = MessageRequest {
                    model: self.model.clone(),
                    max_tokens: self.max_output_tokens,
                    messages: req_messages,
                    system: ctx.system.clone(),
                    tools: if ctx.tools.is_empty() { None } else { Some(ctx.tools.clone()) },
                    tool_choice: None,
                    stream: false,
                    stream_usage: true,
                    temperature: Some(0.0),
                    top_p: None,
                    top_k: None,
                    // 摘要是纯文本抽取任务，显式禁思考：思考型模型（Qwen3/DeepSeek 默认
                    // 开思考）会把 max_tokens 预算耗在 reasoning 上，content 被截成中段
                    // 残片甚至为空（实测 Qwen3.8-27B 8192 预算下 content 只剩无闭合标签
                    // 的尾部碎片，导致畸形摘要注入视图、模型误判任务）。
                    thinking: Some(ThinkingConfig { kind: ThinkingKind::Disabled }),
                    reasoning_effort: None,
                    reasoning_efforts: None,
                    thinking_format: None,
                    thinking_required: false,
                    response_format: None,
                    // E3 归因：压缩影子请求（provider 层附带 `x-ava-compact: 1` 头）。
                    compaction: true,
                };
                // 压缩 LLM 调用 span（GenAI semconv）：与主循环 `llm.completion` 同名同属性，
                // 补 `ava.compaction=true` 区分压缩调用；token 用量同步记入 metrics。
                let started = std::time::Instant::now();
                let span = tracing::info_span!(
                    "llm.completion",
                    gen_ai.operation.name = "chat",
                    gen_ai.request.model = %self.model,
                    gen_ai.provider.name = "compaction",
                    gen_ai.system = "openai",
                    ava.compaction = true,
                );
                let resp = match async { self.provider.send_message(&request, None).await }
                    .instrument(span.clone())
                    .await
                {
                    Ok(resp) => resp,
                    Err(e) => {
                        // 上下文超限：按报错真值上限收缩重放区间后重试一次；无法
                        // 进一步收缩则失败收尾。
                        let message = e.to_string();
                        let shrunk = parse_input_limit_from_error(&message, self.max_output_tokens)
                            .map(|limit| fit_start(&messages, overhead, self.input_budget(limit)));
                        match shrunk {
                            Some(next) if next > start => {
                                tracing::warn!(
                                    model = %self.model,
                                    from = start,
                                    to = next,
                                    error = %message,
                                    "摘要请求上下文超限：收缩重放区间后重试"
                                );
                                start = next;
                                continue;
                            }
                            _ => {
                                span.record("error.type", "provider");
                                span.record("error.message", tracing::field::display(&e));
                                tracing::warn!(model = %self.model, error = %e, "压缩器调用模型失败");
                                self.metrics.record_error("compaction_provider_error");
                                return None;
                            }
                        }
                    }
                };
                let usage = resp.usage.clone();
                self.metrics.record_llm_usage(
                    u64::from(usage.input_tokens),
                    u64::from(usage.output_tokens),
                    u64::from(usage.cache_read) + u64::from(usage.cache_write),
                    0.0,
                    started.elapsed().as_millis() as u64,
                    &self.model,
                    "compaction",
                );
                let text = format_compact_summary(&resp.text());
                return if text.trim().is_empty() {
                    tracing::warn!(model = %self.model, "压缩器摘要为空（模型返回无 content）");
                    None
                } else {
                    Some(text)
                };
            }
            None
        })
    }
}

/// 测试/无头场景的桩压缩器：直接拼接历史文本（不调用模型）。
pub struct StubSummarizer;

impl Compactor for StubSummarizer {
    fn compact(
        &self,
        messages: &[AgentMessage],
        /*ctx*/ _: &CompactionRequestContext,
    ) -> BoxFuture<'_, Option<String>> {
        let messages = messages.to_vec();
        Box::pin(async move {
            if messages.is_empty() {
                return None;
            }
            let mut out = String::from("[compacted] ");
            for m in &messages {
                for t in text_blocks(m) {
                    out.push_str(t);
                    out.push(' ');
                }
            }
            Some(out)
        })
    }
}

#[cfg(test)]
#[path = "summarizer_tests.rs"]
mod tests;
