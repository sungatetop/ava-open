//! `welcome_generate` —— 欢迎页唯一写入入口：入参校验 → 原子落盘 → 记录成功快照。
//!
//! 校验即写入前置条件：不合规入参直接 `Err`（不落盘），模型可据错误提示修正
//! 后再次调用；可控降级项（路径越界、条目不足）在工具内完成并回报。

use std::sync::{Arc, Mutex, PoisonError};

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_harness::transcript::UserPartition;
use ava_providers::types::{ToolCall, ToolDefinition};

use crate::welcome::store::defaults;
use crate::welcome::{truncate_chars, WelcomeCard, WelcomeContext, WelcomeData, WelcomeStore};

use super::text_result;

/// 卡片数量固定 4 张。
const ACTION_COUNT: usize = 4;
/// greeting 字符上限（超出按字符截断补省略号）。
const GREETING_CHARS: usize = 40;
/// 卡片标题 / 指令字符上限。
const ACTION_TITLE_CHARS: usize = 20;
const ACTION_PROMPT_CHARS: usize = 120;

/// 欢迎页写入工具（共享槽位用于本轮成功判定与日志）。
pub struct WelcomeGenerateTool {
    store: WelcomeStore,
    ctx: WelcomeContext,
    written: Arc<Mutex<Option<WelcomeData>>>,
    /// 写入目标分区（请求侧捕获），不读全局座位槽位。
    partition: UserPartition,
}

impl WelcomeGenerateTool {
    pub(crate) fn new(
        store: WelcomeStore,
        ctx: WelcomeContext,
        written: Arc<Mutex<Option<WelcomeData>>>,
        partition: UserPartition,
    ) -> Self {
        Self {
            store,
            ctx,
            written,
            partition,
        }
    }
}

impl AgentTool for WelcomeGenerateTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "welcome_generate".into(),
            description: Some(
                "Persist the welcome page (greeting + exactly 4 action cards) to disk. This is the \
                 only way the welcome page gets updated: call it once you have the context from \
                 welcome_query. Invalid input is rejected with an actionable error — fix and call \
                 again. `workspace_path` must be copied verbatim from welcome_query's \
                 allowed_workspaces; omit it for generic cards."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "greeting": {
                        "type": "string",
                        "description": "Greeting shown on the welcome page (Chinese, <= 30 chars, must differ from recent_greetings)"
                    },
                    "actions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": ACTION_COUNT,
                        "description": "Action cards; provide 4 (missing ones are padded with defaults)",
                        "items": {
                            "type": "object",
                            "properties": {
                                "title": { "type": "string", "description": "Card title (<= 15 chars)" },
                                "prompt": {
                                    "type": "string",
                                    "description": "Full, self-contained instruction sent when the card is clicked"
                                },
                                "workspace_path": {
                                    "type": "string",
                                    "description": "Workspace the card belongs to; must come verbatim from allowed_workspaces"
                                }
                            },
                            "required": ["title", "prompt"]
                        }
                    }
                },
                "required": ["greeting", "actions"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("welcome")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let store = self.store.clone();
        let ctx = self.ctx.clone();
        let written = Arc::clone(&self.written);
        let partition = self.partition.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(text_result(
                    "Cancelled.".into(),
                    json!({ "cancelled": true }),
                ));
            }

            let greeting = arguments
                .get("greeting")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            if greeting.is_empty() {
                return Err(ToolFailure::message(
                    "welcome_generate: 'greeting' 不能为空，请重写 greeting 后再次调用",
                ));
            }

            let raw_actions = arguments
                .get("actions")
                .and_then(Value::as_array)
                .filter(|arr| !arr.is_empty())
                .ok_or_else(|| {
                    ToolFailure::message("welcome_generate: 'actions' 必须是非空数组（1~4 条）")
                })?;

            let mut degraded: Vec<String> = Vec::new();
            let mut actions: Vec<WelcomeCard> = Vec::new();
            for (index, raw) in raw_actions.iter().take(ACTION_COUNT).enumerate() {
                let title = raw
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default();
                let prompt = raw
                    .get("prompt")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default();
                if title.is_empty() || prompt.is_empty() {
                    degraded.push(format!("action[{}] 缺少 title/prompt，已丢弃", index + 1));
                    continue;
                }
                let workspace_path = match raw
                    .get("workspace_path")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                {
                    None => None,
                    Some(path) if ctx.allowed_workspaces.iter().any(|w| w == path) => {
                        Some(path.to_string())
                    }
                    Some(path) => {
                        degraded.push(format!(
                            "action[{}].workspace_path 不在允许列表（{path}），已置空为通用卡片",
                            index + 1
                        ));
                        None
                    }
                };
                actions.push(WelcomeCard {
                    title: truncate_chars(title, ACTION_TITLE_CHARS),
                    prompt: truncate_chars(prompt, ACTION_PROMPT_CHARS),
                    workspace_path,
                });
            }
            if actions.is_empty() {
                return Err(ToolFailure::message(
                    "welcome_generate: 'actions' 全部缺少 title/prompt，请重写后再次调用",
                ));
            }
            // 不足 4 张按位补默认卡片（不报错：内容可用性优先）。
            let fallback = defaults();
            for card in fallback.actions.iter().skip(actions.len()) {
                if actions.len() >= ACTION_COUNT {
                    break;
                }
                actions.push(card.clone());
            }

            let data = WelcomeData {
                greeting: truncate_chars(greeting, GREETING_CHARS),
                actions,
                generated_at: chrono::Utc::now().to_rfc3339(),
                fingerprint: ctx.fingerprint.clone(),
                recent_greetings: WelcomeStore::recent_greetings(store.load(&partition).as_ref()),
            };
            store.save_atomic(&data, &partition).map_err(|e| {
                ToolFailure::message(format!("welcome_generate: 写入 welcome.json 失败: {e}"))
            })?;
            *written.lock().unwrap_or_else(PoisonError::into_inner) = Some(data.clone());

            let text = render_summary(&data, &degraded);
            Ok(text_result(
                text,
                serde_json::to_value(&data).unwrap_or(json!(null)),
            ))
        })
    }
}

/// 写入结果摘要（模型面）：条数、归属数与被降级的条目提示。
fn render_summary(data: &WelcomeData, degraded: &[String]) -> String {
    let bound = data
        .actions
        .iter()
        .filter(|a| a.workspace_path.is_some())
        .count();
    let mut text = format!(
        "welcome 已写入：greeting {} 字，{} 张卡片（{} 张带工作空间归属）。",
        data.greeting.chars().count(),
        data.actions.len(),
        bound
    );
    if !degraded.is_empty() {
        text.push_str("\n降级提示（已写入，如需修正可再次调用本工具）：");
        for item in degraded {
            text.push_str(&format!("\n- {item}"));
        }
    }
    text
}

#[cfg(test)]
#[path = "generate_tests.rs"]
mod tests;
