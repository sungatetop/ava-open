//! `welcome_query` —— 读取欢迎页缓存、陈旧状态、工作空间白名单与最近会话摘要。
//!
//! 只读、免审批。白名单由 handler 侧按最近会话汇总（单一来源），**不接受
//! 模型提供路径**，避免编造。

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_harness::transcript::UserPartition;
use ava_providers::types::{ToolCall, ToolDefinition};

use crate::welcome::{truncate_chars, WelcomeContext, WelcomeSessionBrief, WelcomeStore};

use super::text_result;

/// 最近会话条数缺省 / 上限。
const SESSION_LIMIT_DEFAULT: usize = 10;
const SESSION_LIMIT_MAX: usize = 20;
/// 文本输出中 greeting 的截断上限（`details` 不截断）。
const GREETING_RENDER_LIMIT: usize = 200;

/// 欢迎页上下文查询工具。
pub struct WelcomeQueryTool {
    store: WelcomeStore,
    ctx: WelcomeContext,
    /// 生成目标分区（请求侧捕获），不读全局座位槽位。
    partition: UserPartition,
}

impl WelcomeQueryTool {
    pub(crate) fn new(
        store: WelcomeStore,
        ctx: WelcomeContext,
        partition: UserPartition,
    ) -> Self {
        Self {
            store,
            ctx,
            partition,
        }
    }
}

impl AgentTool for WelcomeQueryTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "welcome_query".into(),
            description: Some(
                "Read the current welcome-page cache plus the context needed to regenerate it: \
                 staleness, recent greetings (avoid repeating them), the allowed workspace paths \
                 (card `workspace_path` must come verbatim from this list) and a summary of the \
                 most recent sessions."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "include_sessions": {
                        "type": "boolean",
                        "description": "Include the recent-session list (default true)"
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Max recent sessions to return (default 10, max 20)"
                    }
                }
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
        let partition = self.partition.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(text_result(
                    "Cancelled.".into(),
                    json!({ "cancelled": true }),
                ));
            }
            let include_sessions = arguments
                .get("include_sessions")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let limit = arguments
                .get("limit")
                .and_then(Value::as_u64)
                .map(|v| (v as usize).clamp(1, SESSION_LIMIT_MAX))
                .unwrap_or(SESSION_LIMIT_DEFAULT);

            let cached = store.load(&partition);
            let stale = cached
                .as_ref()
                .is_none_or(|d| WelcomeStore::is_stale(d, &ctx.fingerprint));
            let recent_greetings = WelcomeStore::recent_greetings(cached.as_ref());
            let sessions: Vec<WelcomeSessionBrief> = if include_sessions {
                ctx.recent_sessions.iter().take(limit).cloned().collect()
            } else {
                Vec::new()
            };

            let text = render(cached.as_ref(), stale, &ctx, &recent_greetings, &sessions);
            let details = json!({
                "source": if cached.is_some() { "cached" } else { "none" },
                "current": cached.as_ref().map(|d| serde_json::to_value(d).unwrap_or(json!(null))),
                "stale": stale,
                "fingerprint": ctx.fingerprint,
                "recent_greetings": recent_greetings,
                "allowed_workspaces": ctx.allowed_workspaces,
                "recent_sessions": sessions,
            });
            Ok(text_result(text, details))
        })
    }
}

/// 组装模型面文本（缓存摘要 + 防重复 greeting + 白名单 + 最近会话）。
fn render(
    cached: Option<&crate::welcome::WelcomeData>,
    stale: bool,
    ctx: &WelcomeContext,
    recent_greetings: &[String],
    sessions: &[WelcomeSessionBrief],
) -> String {
    let mut lines = vec!["# 欢迎页缓存".to_string()];
    match cached {
        Some(d) => {
            lines.push(format!("- 来源：cached（生成于 {}）", d.generated_at));
            lines.push(format!(
                "- greeting：{}",
                truncate_chars(&d.greeting, GREETING_RENDER_LIMIT)
            ));
            for (i, a) in d.actions.iter().enumerate() {
                let ws = a.workspace_path.as_deref().unwrap_or("（通用，无归属）");
                lines.push(format!(
                    "- 卡片 {}：{} | {} | 归属：{}",
                    i + 1,
                    a.title,
                    truncate_chars(&a.prompt, GREETING_RENDER_LIMIT),
                    ws
                ));
            }
        }
        None => lines.push("- 来源：none（暂无缓存，前端当前展示默认卡片）".to_string()),
    }
    lines.push(format!("- 陈旧：{stale}"));
    lines.push(format!("- 本轮会话指纹：{}", ctx.fingerprint));

    lines.push("\n## 近期已生成过的 greeting（不要重复）".to_string());
    if recent_greetings.is_empty() {
        lines.push("-（暂无）".to_string());
    } else {
        lines.extend(recent_greetings.iter().map(|g| format!("- {g}")));
    }

    lines.push("\n## 允许归属的工作空间（workspace_path 只能原样取自这里）".to_string());
    if ctx.allowed_workspaces.is_empty() {
        lines.push("-（暂无，所有卡片都不带 workspace_path）".to_string());
    } else {
        lines.extend(ctx.allowed_workspaces.iter().map(|w| format!("- {w}")));
    }

    lines.push("\n## 最近会话".to_string());
    if sessions.is_empty() {
        lines.push("-（暂无会话）".to_string());
    } else {
        for s in sessions {
            if s.workspace_path.is_empty() {
                lines.push(format!("- {}（更新于 {}）", s.title, s.updated_at));
            } else {
                lines.push(format!(
                    "- {}（更新于 {}，工作空间：{}）",
                    s.title, s.updated_at, s.workspace_path
                ));
            }
        }
    }
    lines.join("\n")
}

#[cfg(test)]
#[path = "query_tests.rs"]
mod tests;
