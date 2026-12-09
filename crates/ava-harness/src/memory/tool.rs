//! 记忆工具：`SaveMemory` / `UpdateMemory` / `RecallMemory` / `SearchMemories` /
//! `ListMemories` / `ReadMemory` / `DeleteMemory`。
//!
//! 原生 `crate::tool::AgentTool` 实现（T3a 原生化），供会话注册
//! （`memory_tools`）与记忆 fork-agent 复用（`agent_memory_tools`）。写入统一走
//! [`MemoryStore::save`] 的结构化路径（name/type/description/body → frontmatter +
//! `MEMORY.md` 索引自动维护），删除走 [`MemoryStore::delete`]（文件与索引行一并
//! 移除），agent 不手写 frontmatter、不手工维护索引。所有工具都做路径边界校验
//! （只读/写记忆目录内）。
//!
//! ## 记忆归属（scope）
//!
//! 写入工具（`SaveMemory` / `UpdateMemory`）带可选 `scope` 参数区分归属：
//! `project`（缺省，工作区本地库）或 `system`（`<data_dir>/memory/` 系统级
//! 全局库，跨工作区共享，类型强制 `user`）。读类工具（`ReadMemory` /
//! `RecallMemory` / `SearchMemories`）经 `with_global` 绑定全局库后自动跨库
//! 覆盖——project 优先、system 兜底（对齐「工作区覆盖全局」惯例），注入索引
//! 中的全局行由此可达，不新增独立工具。

use std::collections::HashSet;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};
use crate::tools::ToolMetadata;

use crate::memory::recall::keyword_relevant_memories;
use crate::memory::scan::scan_memory_files;
use crate::memory::search::{search_memories, DEFAULT_SEARCH_LIMIT};
use crate::memory::store::MemoryStore;
use crate::memory::types::{parse_memory_type, MemoryHeader, MemoryType};

/// 结果归一：`content` = `Value::to_string()`（模型面），`details` = 结构化 value（UI/日志面）。
fn native_result(value: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text { text: value.to_string() }],
        details: value,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}

/// 文本结果归一：`content` = 渲染文本（模型面），`details` = 结构化 value（UI/日志面）。
fn text_result(text: String, details: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text { text }],
        details,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}

/// 解析 `scope` 参数 → 目标库：`project`（缺省）→ 项目级库；`system` → 系统
/// 级全局库（未绑定明确报错，不静默降级写项目库）。
fn scope_target<'a>(
    tool: &str,
    scope: &str,
    project: &'a MemoryStore,
    global: &'a Option<MemoryStore>,
) -> Result<&'a MemoryStore, ToolFailure> {
    match scope {
        "" | "project" => Ok(project),
        "system" => global.as_ref().ok_or_else(|| {
            ToolFailure::message(format!(
                "{tool}: scope 'system' is not available (no global memory store bound in this session)"
            ))
        }),
        other => Err(ToolFailure::message(format!(
            "{tool}: invalid scope '{other}' (expected project|system)"
        ))),
    }
}

/// 跨库合并：把全局库的扫描结果追加到项目级 headers 尾部，同 filename 的全局
/// 条目跳过（project 优先遮蔽，与 `ReadMemory` 的解析顺序一致）。
fn merge_global_headers(
    headers: &mut Vec<MemoryHeader>,
    global: &Option<MemoryStore>,
    tool: &str,
) -> Result<(), ToolFailure> {
    let Some(global) = global else {
        return Ok(());
    };
    let extra =
        scan_memory_files(global.root()).map_err(|e| ToolFailure::message(format!("{tool}: {e}")))?;
    let seen: HashSet<String> = headers.iter().map(|h| h.filename.clone()).collect();
    headers.extend(extra.into_iter().filter(|h| !seen.contains(&h.filename)));
    Ok(())
}

/// `SaveMemory` —— 保存一条跨会话记忆（免审批：写入经 [`MemoryStore::save`]
/// 结构化路径，路径边界锁定记忆目录内，不触碰工作区文件）。
pub struct SaveMemory {
    store: MemoryStore,
    /// 系统级全局库（`scope=system` 写入目标；`None` = 未绑定，该 scope 报错）。
    global: Option<MemoryStore>,
}

impl SaveMemory {
    pub fn new(store: MemoryStore) -> Self {
        Self { store, global: None }
    }

    /// 绑定系统级全局库（`<data_dir>/memory/`）；`None` = 仅项目级。
    pub fn with_global(mut self, global: Option<MemoryStore>) -> Self {
        self.global = global;
        self
    }
}

impl AgentTool for SaveMemory {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "SaveMemory".into(),
            description: Some(
                "Save a cross-session memory. Type is one of: user, feedback, project, reference. \
                 Provide a concise one-line description used for later relevance matching, and the \
                 memory body. Only save non-obvious facts not derivable from the project state. \
                 Pass scope 'system' only for user-level facts that apply across all workspaces \
                 (then type must be 'user')."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Memory name/title" },
                    "type": { "type": "string", "enum": ["user", "feedback", "project", "reference"] },
                    "description": { "type": "string", "description": "One-line description (relevance keywords)" },
                    "body": { "type": "string", "description": "Memory content" },
                    "scope": { "type": "string", "enum": ["project", "system"],
                               "description": "Memory scope: 'project' (default) = workspace-local; 'system' = user-level global memory shared across all workspaces (type must be 'user')" }
                },
                "required": ["name", "type", "description", "body"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        // 免审批（对齐 claude-code记忆写入语义）：落点固定在记忆目录内、
        // frontmatter/索引由代码维护，无任意文件写入面。
        ToolMetadata::low("memory")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let store = self.store.clone();
        let global = self.global.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let name = arguments.get("name").and_then(Value::as_str).unwrap_or("").to_string();
            let ty = arguments.get("type").and_then(Value::as_str).unwrap_or("");
            let description = arguments.get("description").and_then(Value::as_str).unwrap_or("").to_string();
            let body = arguments.get("body").and_then(Value::as_str).unwrap_or("").to_string();
            if name.trim().is_empty() {
                return Err(ToolFailure::message("save_memory: 'name' is required"));
            }
            let memory_type = parse_memory_type(ty).ok_or_else(|| {
                ToolFailure::message(format!(
                    "save_memory: invalid type '{ty}' (expected user|feedback|project|reference)"
                ))
            })?;
            // 归属：project（缺省）→ 项目级库；system → 系统级全局库，且类型
            // 强制 user（系统级库 = 跨工作区用户画像，非 user 内容留在项目级）。
            let scope = arguments.get("scope").and_then(Value::as_str).unwrap_or("project").trim();
            let target = scope_target("save_memory", scope, &store, &global)?;
            if scope == "system" && memory_type != MemoryType::User {
                return Err(ToolFailure::message(
                    "save_memory: scope 'system' memories must be type 'user' \
                     (system scope stores user-level facts shared across workspaces)",
                ));
            }
            let path = target
                .save(&name, memory_type, &description, &body)
                .map_err(|e| ToolFailure::message(format!("save_memory: {e}")))?;
            Ok(native_result(json!({ "ok": true, "path": path.to_string_lossy() })))
        })
    }
}

/// `RecallMemory` —— 按关键词召回相关记忆（低风险）。
pub struct RecallMemory {
    store: MemoryStore,
    /// 系统级全局库（跨库召回兜底；`None` = 仅项目级）。
    global: Option<MemoryStore>,
}

impl RecallMemory {
    pub fn new(store: MemoryStore) -> Self {
        Self { store, global: None }
    }

    /// 绑定系统级全局库；`None` = 仅项目级。
    pub fn with_global(mut self, global: Option<MemoryStore>) -> Self {
        self.global = global;
        self
    }
}

impl AgentTool for RecallMemory {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "RecallMemory".into(),
            description: Some(
                "Recall memories relevant to a query. Returns matching memory filenames and \
                 descriptions so you can then read the specific files. Use when the user references \
                 prior context or you need remembered facts."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "What to recall about" }
                },
                "required": ["query"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("memory")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let store = self.store.clone();
        let global = self.global.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let query = arguments.get("query").and_then(Value::as_str).unwrap_or("").to_string();
            let mut headers =
                scan_memory_files(store.root()).map_err(|e| ToolFailure::message(format!("RecallMemory: {e}")))?;
            merge_global_headers(&mut headers, &global, "RecallMemory")?;
            let hits = keyword_relevant_memories(&query, &headers, &[]);
            let items: Vec<Value> = hits
                .iter()
                .map(|h| {
                    json!({
                        "filename": h.filename,
                        "type": h.memory_type.map(|t| t.as_str()).unwrap_or("unknown"),
                        "description": h.description,
                    })
                })
                .collect();
            Ok(native_result(json!({ "query": query, "memories": items })))
        })
    }
}

/// `SearchMemories`（`memory_search`）—— 确定性全文检索记忆（无 LLM，搜正文；
/// 只读免审批）。与 LLM 召回的 [`RecallMemory`] 互补：本工具搜记忆正文，
/// recall 仅按 filename/description 由子查询语义选择。
pub struct SearchMemories {
    store: MemoryStore,
    /// 系统级全局库（跨库检索兜底；`None` = 仅项目级）。
    global: Option<MemoryStore>,
}

impl SearchMemories {
    pub fn new(store: MemoryStore) -> Self {
        Self { store, global: None }
    }

    /// 绑定系统级全局库；`None` = 仅项目级。
    pub fn with_global(mut self, global: Option<MemoryStore>) -> Self {
        self.global = global;
        self
    }
}

impl AgentTool for SearchMemories {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "memory_search".into(),
            description: Some(
                "Search the persistent memory store for prior facts, preferences, lessons, and \
                 project notes. Rank combines text relevance and recency, and the full memory \
                 body is searched. Search BEFORE repeating work a prior session may have already \
                 learned. Pass an empty query to list the most recent memories."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Keywords to search for; pass an empty string to list the most recent memories" },
                    "limit": { "type": "integer", "description": "Max results (default 5, max 20)" }
                },
                "required": ["query"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("memory")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let store = self.store.clone();
        let global = self.global.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let query = arguments.get("query").and_then(Value::as_str).unwrap_or("").to_string();
            let limit = arguments
                .get("limit")
                .and_then(Value::as_u64)
                .map(|v| v as usize)
                .unwrap_or(DEFAULT_SEARCH_LIMIT);
            let mut headers = scan_memory_files(store.root())
                .map_err(|e| ToolFailure::message(format!("memory_search: {e}")))?;
            merge_global_headers(&mut headers, &global, "memory_search")?;
            let hits = search_memories(&query, limit, &headers);
            if hits.is_empty() {
                return Ok(text_result(
                    "No matching memories.".into(),
                    json!({ "query": query, "results": [] }),
                ));
            }
            let text = hits
                .iter()
                .map(|h| format!("- [{}] {} — {}", h.filename, h.description, h.snippet))
                .collect::<Vec<_>>()
                .join("\n");
            let results: Vec<Value> = hits
                .iter()
                .map(|h| {
                    json!({
                        "filename": h.filename,
                        "description": h.description,
                        "snippet": h.snippet,
                        "score": h.score,
                    })
                })
                .collect();
            Ok(text_result(text, json!({ "query": query, "results": results })))
        })
    }
}

/// `ListMemories` —— 列出记忆目录与索引（低风险）。
pub struct ListMemories {
    store: MemoryStore,
}

impl ListMemories {
    pub fn new(store: MemoryStore) -> Self {
        Self { store }
    }
}

impl AgentTool for ListMemories {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ListMemories".into(),
            description: Some(
                "List all memory topic files with their type and one-line description, plus the \
                 MEMORY.md index."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("memory")
    }

    fn execute(
        &self,
        _call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let store = self.store.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let entrypoint =
                store.entrypoint().map_err(|e| ToolFailure::message(format!("ListMemories: {e}")))?;
            let headers = store.list().map_err(|e| ToolFailure::message(format!("ListMemories: {e}")))?;
            let items: Vec<Value> = headers
                .iter()
                .map(|h| {
                    json!({
                        "filename": h.filename,
                        "type": h.memory_type.map(|t| t.as_str()).unwrap_or("unknown"),
                        "description": h.description,
                    })
                })
                .collect();
            Ok(native_result(json!({ "index": entrypoint.trim(), "memories": items })))
        })
    }
}

/// `ReadMemory` —— 读取一条记忆的完整内容（低风险）。
pub struct ReadMemory {
    store: MemoryStore,
    /// 系统级全局库（读取兜底；`None` = 仅项目级）。
    global: Option<MemoryStore>,
}

impl ReadMemory {
    pub fn new(store: MemoryStore) -> Self {
        Self { store, global: None }
    }

    /// 绑定系统级全局库；`None` = 仅项目级。
    pub fn with_global(mut self, global: Option<MemoryStore>) -> Self {
        self.global = global;
        self
    }
}

impl AgentTool for ReadMemory {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ReadMemory".into(),
            description: Some(
                "Read one memory topic file. Returns its name, type, description and body."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "filename": { "type": "string", "description": "Memory filename, e.g. user-role.md" }
                },
                "required": ["filename"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("memory")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let store = self.store.clone();
        let global = self.global.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let filename = arguments.get("filename").and_then(Value::as_str).unwrap_or("").trim();
            if filename.is_empty() {
                return Err(ToolFailure::message("ReadMemory: 'filename' is required"));
            }
            // 项目级优先、系统级兜底（注入索引中的全局行由此可达）。
            let file = match store
                .load(filename)
                .map_err(|e| ToolFailure::message(format!("ReadMemory: {e}")))?
            {
                Some(file) => file,
                None => {
                    let global = global.as_ref().ok_or_else(|| {
                        ToolFailure::message(format!("ReadMemory: memory not found: {filename}"))
                    })?;
                    global
                        .load(filename)
                        .map_err(|e| ToolFailure::message(format!("ReadMemory: {e}")))?
                        .ok_or_else(|| {
                            ToolFailure::message(format!("ReadMemory: memory not found: {filename}"))
                        })?
                }
            };
            Ok(native_result(json!({
                "filename": file.filename,
                "name": file.name,
                "type": file.memory_type.map(|t| t.as_str()).unwrap_or("unknown"),
                "description": file.description,
                "body": file.body,
            })))
        })
    }
}

/// `UpdateMemory` —— 按 filename 部分更新一条记忆（免审批，同 SaveMemory：
/// 落点锁定记忆目录内，frontmatter/索引由代码维护）。
pub struct UpdateMemory {
    store: MemoryStore,
    /// 系统级全局库（`scope=system` 定位目标；`None` = 未绑定，该 scope 报错）。
    global: Option<MemoryStore>,
}

impl UpdateMemory {
    pub fn new(store: MemoryStore) -> Self {
        Self { store, global: None }
    }

    /// 绑定系统级全局库；`None` = 仅项目级。
    pub fn with_global(mut self, global: Option<MemoryStore>) -> Self {
        self.global = global;
        self
    }
}

impl AgentTool for UpdateMemory {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "UpdateMemory".into(),
            description: Some(
                "Partially update one memory topic file by filename: only the fields you provide \
                 are changed. `body` replaces the whole content — ReadMemory first if you need to \
                 merge instead of overwrite. Renaming is not supported (delete + save instead). \
                 Memories saved with scope 'system' live in the global store: pass scope 'system' \
                 to update them."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "filename": { "type": "string", "description": "Memory filename, e.g. user-role.md" },
                    "type": { "type": "string", "enum": ["user", "feedback", "project", "reference"],
                              "description": "New memory type (optional)" },
                    "description": { "type": "string", "description": "New one-line description (optional)" },
                    "body": { "type": "string", "description": "New full memory content (optional, replaces whole body)" },
                    "scope": { "type": "string", "enum": ["project", "system"],
                               "description": "Which store holds the memory: 'project' (default) or 'system' (global user-level memory; type must stay 'user')" }
                },
                "required": ["filename"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("memory")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let store = self.store.clone();
        let global = self.global.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let filename = arguments.get("filename").and_then(Value::as_str).unwrap_or("").trim();
            if filename.is_empty() {
                return Err(ToolFailure::message("UpdateMemory: 'filename' is required"));
            }
            let memory_type = match arguments.get("type").and_then(Value::as_str) {
                None => None,
                Some(ty) => Some(parse_memory_type(ty).ok_or_else(|| {
                    ToolFailure::message(format!(
                        "UpdateMemory: invalid type '{ty}' (expected user|feedback|project|reference)"
                    ))
                })?),
            };
            let description = arguments
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_string);
            let body = arguments.get("body").and_then(Value::as_str).map(str::to_string);
            if memory_type.is_none() && description.is_none() && body.is_none() {
                return Err(ToolFailure::message(
                    "UpdateMemory: provide at least one of 'type' | 'description' | 'body'",
                ));
            }
            // 归属定位：system 全局库中类型强制 user（同 save_memory 语义）。
            let scope = arguments.get("scope").and_then(Value::as_str).unwrap_or("project").trim();
            let target = scope_target("UpdateMemory", scope, &store, &global)?;
            if scope == "system" && matches!(memory_type, Some(ty) if ty != MemoryType::User) {
                return Err(ToolFailure::message(
                    "UpdateMemory: scope 'system' memories must be type 'user'",
                ));
            }
            let path = target
                .update(
                    filename,
                    memory_type,
                    description.as_deref(),
                    body.as_deref(),
                )
                .map_err(|e| ToolFailure::message(format!("UpdateMemory: {e}")))?;
            Ok(native_result(json!({ "ok": true, "path": path.to_string_lossy() })))
        })
    }
}

/// `DeleteMemory` —— 删除一条记忆（文件 + 索引行，写风险，需审批）。
pub struct DeleteMemory {
    store: MemoryStore,
}

impl DeleteMemory {
    pub fn new(store: MemoryStore) -> Self {
        Self { store }
    }
}

impl AgentTool for DeleteMemory {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "DeleteMemory".into(),
            description: Some(
                "Delete one memory topic file; its MEMORY.md index line is removed automatically. \
                 MEMORY.md itself cannot be deleted."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "filename": { "type": "string", "description": "Memory filename to delete" }
                },
                "required": ["filename"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("memory")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let store = self.store.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let filename = arguments.get("filename").and_then(Value::as_str).unwrap_or("").trim();
            if filename.is_empty() {
                return Err(ToolFailure::message("DeleteMemory: 'filename' is required"));
            }
            if filename.eq_ignore_ascii_case(crate::memory::index::ENTRYPOINT_NAME) {
                return Err(ToolFailure::message("DeleteMemory: MEMORY.md cannot be deleted"));
            }
            store
                .delete(filename)
                .map_err(|e| ToolFailure::message(format!("DeleteMemory: {e}")))?;
            Ok(native_result(json!({ "ok": true, "deleted": filename })))
        })
    }
}

/// 便捷：返回注册进引擎的记忆工具列表（主会话用）。
///
/// 含 `ReadMemory`：`RecallMemory`/`UpdateMemory` 的指引均要求「先读全文再操作」
/// （recall → read specific files；update 合并前 ReadMemory first），缺它会导致
/// agent 无法读记忆原文、被迫自建工作区缓存副本（2026-10-16 Ava3 实证）。
///
/// `global` 为系统级全局库（`<data_dir>/memory/`）：传入后写入工具支持
/// `scope=system`（类型强制 user），读类工具跨库覆盖（project 优先、system
/// 兜底）——注入索引中的全局行由此可达；`None` = 纯项目级工具面。
pub fn memory_tools(store: MemoryStore, global: Option<MemoryStore>) -> Vec<Arc<dyn AgentTool>> {
    vec![
        Arc::new(SaveMemory::new(store.clone()).with_global(global.clone())),
        Arc::new(UpdateMemory::new(store.clone()).with_global(global.clone())),
        Arc::new(RecallMemory::new(store.clone()).with_global(global.clone())),
        Arc::new(ReadMemory::new(store.clone()).with_global(global.clone())),
        Arc::new(SearchMemories::new(store).with_global(global)),
    ]
}

/// 便捷：记忆 fork-agent 的工具集合（List/Read/Save/Update/Delete；RecallMemory
/// 仅供主会话按需召回，agent 直接 list/read 即可）。
pub fn agent_memory_tools(store: MemoryStore) -> Vec<Arc<dyn AgentTool>> {
    vec![
        Arc::new(ListMemories::new(store.clone())),
        Arc::new(ReadMemory::new(store.clone())),
        Arc::new(SaveMemory::new(store.clone())),
        Arc::new(UpdateMemory::new(store.clone())),
        Arc::new(DeleteMemory::new(store)),
    ]
}

/// 便捷：提取工具定义列表（fork-agent 组装请求用）。
pub fn tool_definitions(tools: &[Arc<dyn AgentTool>]) -> Vec<ToolDefinition> {
    tools.iter().map(|t| t.definition()).collect()
}

#[cfg(test)]
#[path = "tool_tests.rs"]
mod tests;
