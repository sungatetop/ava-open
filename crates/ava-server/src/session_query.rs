//! 会话历史检索工具（`session_search` / `session_read`，设计
//! `docs/ava-memory/design/ava-memory-prompt-alignment-dsh.md` §3.3 最小集，对齐 dsh
//! `session-query`）：跨会话全文搜索返回每会话最强匹配 + 命中上下文窗口读取；
//! 谱系类三件套待 ava 出现祖先/派生会话语义后再补。
//!
//! - **授权边界**：检索/读取的存储分区在构造期显式传入（[`UserPartition`]），
//!   默认作用域 [`SessionQueryScope::Current`] 下 `SessionStore` 由分区 + 会话
//!   workspace 派生 `projects/<hash>` 目录，其他 workspace 的会话结构性不可见；
//!   `session_read` 另有 session_id 文件名安全校验防拼接逃逸。
//! - **作用域注入**：后台 fork-agent（欢迎页生成）需要跨工作空间取细节时，
//!   以 [`SessionQueryScope::Allowed`] 注入「允许路径集合」（白名单由宿主从
//!   最近会话派生），工具 schema 相应多出可选 `workspace` 参数；越界直接拒绝。
//!   主对话装配保持 `Current`，schema 与行为不变。
//! - **缺省上限**：100 条 / 30s 截止（对齐 dsh，常量由 `ava-transcript` 持有）。
//! - 只读、免审批（`ToolMetadata::low`），随会话装配注入（`handle_assembly`）。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_harness::transcript::search::{
    SessionSearchResults, DEFAULT_MAX_SEARCH_RESULTS, DEFAULT_SEARCH_TIMEOUT_MS,
};
use ava_harness::transcript::{
    SessionStore, TranscriptBlock, TranscriptItem, TranscriptRole, UserPartition,
};
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};

/// 会话检索作用域：决定 schema 是否暴露 `workspace` 参数，以及允许的路径集合。
#[derive(Clone, Debug, Default)]
pub enum SessionQueryScope {
    /// 只读构造时给定的工作空间（主对话现状）。
    #[default]
    Current,
    /// 允许在给定路径集合内检索（后台 fork-agent；路径来自宿主白名单）。
    Allowed(Vec<PathBuf>),
}

/// `session_read` 窗口前后条数缺省。
const WINDOW_DEFAULT_SPAN: usize = 2;
/// `session_read` 窗口前后条数上限。
const WINDOW_MAX_SPAN: usize = 20;
/// 单条 item 渲染文本上限（约束窗口输出体积）。
const ITEM_RENDER_LIMIT: usize = 2000;

/// 文本结果归一：`content` = 渲染文本（模型面），`details` = 结构化 value（UI/日志面）。
fn text_result(text: String, details: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text { text }],
        details,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}

/// `session_search` —— 跨会话全文搜索（只读免审批）。返回当前 workspace 下
/// 每个会话的最强匹配（首个命中）与片段；调用方会话排除在结果外（当前
/// 上下文已含其内容，对齐 dsh）。
pub struct SessionSearch {
    partition: UserPartition,
    workspace: PathBuf,
    /// 调用方会话 id（从结果中排除）。
    current_session_id: String,
    scope: SessionQueryScope,
}

impl SessionSearch {
    pub fn new(partition: UserPartition, workspace: PathBuf, current_session_id: String) -> Self {
        Self {
            partition,
            workspace,
            current_session_id,
            scope: SessionQueryScope::Current,
        }
    }

    /// 注入检索作用域（缺省 [`SessionQueryScope::Current`]）。
    pub fn with_scope(mut self, scope: SessionQueryScope) -> Self {
        self.scope = scope;
        self
    }
}

impl AgentTool for SessionSearch {
    fn definition(&self) -> ToolDefinition {
        let description = match self.scope {
            SessionQueryScope::Current => {
                "Full-text search prior sessions of the current workspace and return the \
                 strongest matching message from each session (newest first). Use it to recover \
                 context, decisions, or prior work from earlier sessions instead of guessing. \
                 Follow a hit with session_read to see the surrounding conversation."
            }
            SessionQueryScope::Allowed(_) => {
                "Full-text search prior sessions and return the strongest matching message from \
                 each session (newest first). Defaults to the current workspace; pass `workspace` \
                 (one of the allowed workspaces) to search another one. Follow a hit with \
                 session_read to see the surrounding conversation."
            }
        };
        let mut properties = json!({
            "query": { "type": "string", "description": "Literal text to search for (case-insensitive)" }
        });
        if matches!(self.scope, SessionQueryScope::Allowed(_)) {
            properties["workspace"] = json!({
                "type": "string",
                "description": "Workspace path to search; must be one of the allowed workspaces (omit to use the default workspace)"
            });
        }
        ToolDefinition {
            name: "session_search".into(),
            description: Some(description.into()),
            input_schema: json!({
                "type": "object",
                "properties": properties,
                "required": ["query"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("session")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let partition = self.partition.clone();
        let workspace = self.workspace.clone();
        let scope = self.scope.clone();
        let current_session_id = self.current_session_id.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(text_result(
                    "Cancelled.".into(),
                    json!({ "cancelled": true }),
                ));
            }
            let Some(query) = arguments.get("query").and_then(Value::as_str) else {
                return Err(ToolFailure::message("session_search: 'query' is required"));
            };
            let workspace = resolve_workspace(&scope, &workspace, &arguments, "session_search")?;
            let store = SessionStore::in_partition(&partition, &workspace)
                .map_err(|e| ToolFailure::message(format!("session_search: {e}")))?;
            let deadline = Instant::now() + Duration::from_millis(DEFAULT_SEARCH_TIMEOUT_MS);
            let results = store
                .search_sessions(
                    query,
                    DEFAULT_MAX_SEARCH_RESULTS,
                    deadline,
                    Some(&current_session_id),
                )
                .map_err(|e| ToolFailure::message(format!("session_search: {e}")))?;
            let text = render_search_results(&results);
            let details = json!({
                "query": query,
                "truncated": results.truncated,
                "results": results.hits.iter().map(|h| json!({
                    "session_id": h.session_id,
                    "seq": h.seq,
                    "snippet": h.snippet,
                })).collect::<Vec<_>>(),
            });
            Ok(text_result(text, details))
        })
    }
}

/// `session_read` —— 读取命中 item 的上下文窗口（只读免审批）。`session_id` +
/// `seq` 取自 `session_search` 命中，前后各 `before`/`after` 条（缺省 2，上限 20）。
pub struct SessionRead {
    partition: UserPartition,
    workspace: PathBuf,
    scope: SessionQueryScope,
}

impl SessionRead {
    pub fn new(partition: UserPartition, workspace: PathBuf) -> Self {
        Self {
            partition,
            workspace,
            scope: SessionQueryScope::Current,
        }
    }

    /// 注入读取作用域（缺省 [`SessionQueryScope::Current`]）。
    pub fn with_scope(mut self, scope: SessionQueryScope) -> Self {
        self.scope = scope;
        self
    }
}

impl AgentTool for SessionRead {
    fn definition(&self) -> ToolDefinition {
        let mut properties = json!({
            "session_id": { "type": "string", "description": "Target session id from a session_search hit" },
            "seq": { "type": "integer", "description": "Target item sequence from the hit" },
            "before": { "type": "integer", "description": "Context items before the hit (default 2, max 20)" },
            "after": { "type": "integer", "description": "Context items after the hit (default 2, max 20)" }
        });
        if matches!(self.scope, SessionQueryScope::Allowed(_)) {
            properties["workspace"] = json!({
                "type": "string",
                "description": "Workspace path the session belongs to; must be one of the allowed workspaces (omit to use the default workspace)"
            });
        }
        ToolDefinition {
            name: "session_read".into(),
            description: Some(
                "Read the conversation around a session_search hit: pass the session_id and seq \
                 from the hit, with optional context span before/after (default 2, max 20)."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": properties,
                "required": ["session_id", "seq"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("session")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let partition = self.partition.clone();
        let workspace = self.workspace.clone();
        let scope = self.scope.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(text_result(
                    "Cancelled.".into(),
                    json!({ "cancelled": true }),
                ));
            }
            let Some(session_id) = arguments.get("session_id").and_then(Value::as_str) else {
                return Err(ToolFailure::message(
                    "session_read: 'session_id' is required",
                ));
            };
            let Some(seq) = non_negative_usize(&arguments, "seq") else {
                return Err(ToolFailure::message(
                    "session_read: 'seq' must be a non-negative integer",
                ));
            };
            let before = window_span(&arguments, "before");
            let after = window_span(&arguments, "after");
            let workspace = resolve_workspace(&scope, &workspace, &arguments, "session_read")?;
            let store = SessionStore::in_partition(&partition, &workspace)
                .map_err(|e| ToolFailure::message(format!("session_read: {e}")))?;
            let window = store
                .read_window(session_id, seq, before, after)
                .map_err(|e| ToolFailure::message(format!("session_read: {e}")))?;
            let text = render_window(session_id, seq, &window);
            let details = json!({
                "session_id": session_id,
                "seq": seq,
                "items": window.len(),
            });
            Ok(text_result(text, details))
        })
    }
}

/// 解析非负整数参数（负数/非整数返回 None）。
fn non_negative_usize(args: &Value, key: &str) -> Option<usize> {
    args.get(key)?
        .as_i64()
        .filter(|v| *v >= 0)
        .map(|v| v as usize)
}

/// 解析检索目标工作空间：作用域授权后返回**白名单内的原始路径**（不用模型
/// 传入的字符串拼路径）。
///
/// - [`SessionQueryScope::Current`]：固定构造期工作空间，`workspace` 入参被忽略。
/// - [`SessionQueryScope::Allowed`]：缺省回退构造期工作空间；给了 `workspace`
///   则须归一化后命中白名单，否则 `Err`。
fn resolve_workspace(
    scope: &SessionQueryScope,
    default: &Path,
    args: &Value,
    tool: &str,
) -> Result<PathBuf, ToolFailure> {
    let SessionQueryScope::Allowed(allowed) = scope else {
        return Ok(default.to_path_buf());
    };
    let requested = args
        .get("workspace")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let Some(requested) = requested else {
        return Ok(default.to_path_buf());
    };
    let target = normalize_workspace_path(requested);
    allowed
        .iter()
        .find(|candidate| normalize_workspace_path(&candidate.to_string_lossy()) == target)
        .cloned()
        .ok_or_else(|| ToolFailure::message(format!("{tool}: workspace not allowed: {requested}")))
}

/// 归一化工作空间路径：剥离 Windows verbatim 前缀（`\\?\` / `\\?\UNC\`）、
/// 分隔符统一为 `/`、去尾分隔符。
///
/// 仅用于**授权比对**（`\\?\C:\x` 与 `C:\x` 视为同一路径）；存储目录仍由
/// [`SessionStore`] 自行 canonicalize 派生，不走本函数。
pub fn normalize_workspace_path(path: &str) -> String {
    let stripped = ava_harness::transcript::strip_verbatim_prefix(path.trim());
    let unified = stripped.replace('\\', "/");
    let trimmed = unified.trim_end_matches('/');
    if trimmed.is_empty() {
        unified
    } else {
        trimmed.to_string()
    }
}

/// 解析窗口跨度参数：缺省 [`WINDOW_DEFAULT_SPAN`]，钳制到 `[0, WINDOW_MAX_SPAN]`。
fn window_span(args: &Value, key: &str) -> usize {
    non_negative_usize(args, key)
        .unwrap_or(WINDOW_DEFAULT_SPAN)
        .min(WINDOW_MAX_SPAN)
}

/// 搜索结果渲染（对齐 dsh presentation 的列表形态）。
fn render_search_results(results: &SessionSearchResults) -> String {
    if results.hits.is_empty() {
        return "No prior session matches found.".into();
    }
    let mut lines = vec![format!("Session search results ({}):", results.hits.len())];
    for (index, hit) in results.hits.iter().enumerate() {
        lines.push(String::new());
        lines.push(format!(
            "{}. Session {} — best match seq {}",
            index + 1,
            hit.session_id,
            hit.seq
        ));
        lines.push(format!("   Snippet: {}", hit.snippet));
    }
    if results.truncated {
        lines.push(String::new());
        lines.push(
            "Result set truncated (cap or time limit reached). Narrow the query to find additional matches."
                .into(),
        );
    }
    lines.join("\n")
}

/// 窗口渲染：逐条 `seq [role] text`。
fn render_window(session_id: &str, seq: usize, window: &[(usize, TranscriptItem)]) -> String {
    let mut lines = vec![format!("Session {session_id} — context around seq {seq}:")];
    for (idx, item) in window {
        let text = truncate_chars(&item_text(item), ITEM_RENDER_LIMIT);
        lines.push(format!("- seq {idx} [{}] {text}", item_label(item)));
    }
    lines.join("\n")
}

/// 条目角色标签：消息角色小写，无消息的元条目用 item 类型。
fn item_label(item: &TranscriptItem) -> String {
    match item.message.as_ref().map(|m| m.role) {
        Some(TranscriptRole::User) => "user".into(),
        Some(TranscriptRole::Assistant) => "assistant".into(),
        Some(TranscriptRole::Tool) => "tool".into(),
        Some(TranscriptRole::Notice) => "notice".into(),
        None => item.item_type.clone(),
    }
}

/// 条目文本：拼接 Text 块；无文本时回退工具结果正文 / 轮次 result。
fn item_text(item: &TranscriptItem) -> String {
    let Some(message) = item.message.as_ref() else {
        return item.result.clone().unwrap_or_default();
    };
    let mut text = String::new();
    let mut tool_result: Option<&str> = None;
    for block in &message.content {
        match block {
            TranscriptBlock::Text { text: part } => {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(part);
            }
            TranscriptBlock::ToolResult { content, .. } => {
                tool_result.get_or_insert(content);
            }
            _ => {}
        }
    }
    if !text.is_empty() {
        return text;
    }
    tool_result.unwrap_or_default().to_string()
}

/// 按字符数截断（字符边界安全），截断处以 `…` 标记。
fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let truncated: String = text.chars().take(max_chars).collect();
    format!("{truncated}…")
}

#[cfg(test)]
#[path = "session_query_tests.rs"]
mod tests;
