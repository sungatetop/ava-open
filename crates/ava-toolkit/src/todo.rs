//! TodoWrite — 内置任务列表管理工具。
//!
//! - 模型整体替换当前任务列表（pending / in_progress / completed）。
//! - 持久化路径由宿主在构造时注入（如 ava-server 按会话注入
//!   `<data_dir>/projects/<project-dir>/todos/<sessionId>.json`），本模块不做
//!   环境变量覆盖或工作空间兜底（落盘位置统一遵循平台数据目录约定）。
//! - 全部完成时清空持久化文件。
//! - 校验：`todos` 非空、`content` 非空、`activeForm` 非空。
//! - 返回 `oldTodos` / `newTodos` / `verificationNudgeNeeded`；每个待办项带后端
//!   分配的 `id`（同 content 尽力沿用旧 id；当前前端按状态/消息分组渲染，id 留作
//!   需要跨更新身份的消费方使用）。

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::{ToolCall, ToolDefinition};
use ava_harness::tools::ToolMetadata;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::native::finalize;

/// 单个待办状态（无 cancelled 态）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

/// 单个待办项。
///
/// `id` 由后端在写入时分配（模型入参不含 id）：与旧列表同 `content` 的项尽力沿用旧
/// id（content 变更视为新待办）；`serde(default)` 兼容无 id 的历史落盘文件。当前
/// 前端渲染按状态/消息定位，id 供需要跨更新身份的消费方预留。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TodoItem {
    #[serde(default)]
    pub id: String,
    pub content: String,
    #[serde(rename = "activeForm")]
    pub active_form: String,
    pub status: TodoStatus,
}

impl TodoItem {
    /// 是否已完成。
    pub fn is_completed(&self) -> bool {
        matches!(self.status, TodoStatus::Completed)
    }
}

/// TodoWrite 整表快照事件回调（阶段 D 事件化）：宿主注入（如 ava-server 桥接
/// transcript `todo_write` notice），execute 落盘后以最新整表 fire。`None` =
/// 仅文件持久化（CLI 等无事件流场景）。
pub type TodoEventSink = std::sync::Arc<dyn Fn(&[TodoItem]) + Send + Sync>;

/// TodoWrite 工具。
#[derive(Clone)]
pub struct TodoWrite {
    /// 持久化路径（宿主构造时注入，如按会话隔离的 `todos/<sessionId>.json`）。
    store_path: std::path::PathBuf,
    /// 整表快照事件回调（`None` = 仅文件持久化）。
    event_sink: Option<TodoEventSink>,
}

impl TodoWrite {
    pub fn new(store_path: std::path::PathBuf) -> Self {
        Self {
            store_path,
            event_sink: None,
        }
    }

    /// 注入整表快照事件回调（事件流权威场景，宿主桥接 transcript 投影）。
    pub fn with_event_sink(store_path: std::path::PathBuf, sink: TodoEventSink) -> Self {
        Self {
            store_path,
            event_sink: Some(sink),
        }
    }
}

impl AgentTool for TodoWrite {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "TodoWrite".into(),
            description: Some(
                "Use this tool to create and manage a structured task list for the current \
                 session. It helps you track progress, organize complex work, and lets the \
                 user follow your progress.\n\
                 \n\
                 ## When to Use\n\
                 - Complex multi-step tasks: 3 or more distinct steps or actions\n\
                 - Non-trivial tasks that need planning or multiple operations\n\
                 - The user explicitly asks for a todo list, or provides multiple tasks at once\n\
                 - Right after receiving new instructions: capture them as todos before starting\n\
                 - Mark a task in_progress BEFORE beginning work\n\
                 \n\
                 ## When NOT to Use\n\
                 - A single, straightforward task, or fewer than 3 trivial steps — just do it directly\n\
                 - Purely conversational or informational requests (explanations, questions, opinions)\n\
                 \n\
                 ## Task States\n\
                 - pending: not yet started\n\
                 - in_progress: currently working on — exactly ONE task at a time (not zero, not more)\n\
                 - completed: fully finished\n\
                 \n\
                 ## Rules\n\
                 - Each call REPLACES the whole list: send every task, including unchanged ones\n\
                 - Mark a task completed IMMEDIATELY after finishing it — never batch completions\n\
                 - Finish the current task before starting a new one\n\
                 - Only mark completed when FULLY done: failing tests, partial work, or unresolved \
                 errors stay in_progress; when blocked, add a new task describing what must be resolved\n\
                 - Remove tasks that are no longer relevant\n\
                 - Two forms per task: content is the imperative (\"Run tests\"), activeForm is the \
                 present continuous shown while working (\"Running tests\")"
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "content": { "type": "string" },
                                "activeForm": { "type": "string" },
                                "status": { "type": "string", "enum": ["pending", "in_progress", "completed"] }
                            },
                            "required": ["content", "activeForm", "status"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["todos"],
                "additionalProperties": false
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("meta")
    }

    fn execute(
        &self,
        call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let store_path = self.store_path.clone();
        let event_sink = self.event_sink.clone();
        Box::pin(async move {
            let todos = arguments
                .get("todos")
                .and_then(Value::as_array)
                .ok_or_else(|| ToolFailure::message("TodoWrite: missing 'todos' array"))?;
            let old_todos = read_store(&store_path).map_err(ToolFailure::message)?;
            let mut items = parse_todos(todos).map_err(ToolFailure::message)?;
            validate_todos(&items).map_err(ToolFailure::message)?;
            assign_todo_ids(&mut items, &old_todos);

            let all_done = items.iter().all(TodoItem::is_completed);
            let persisted = if all_done {
                Vec::new()
            } else {
                items.clone()
            };
            write_store(&store_path, &persisted).map_err(ToolFailure::message)?;
            // 整表快照事件（事件流权威投影；落盘成功后 fire，失败不阻塞工具返回）。
            if let Some(sink) = &event_sink {
                sink(&items);
            }

            let verification_nudge_needed = (all_done
                && items.len() >= 3
                && !items
                    .iter()
                    .any(|todo| todo.content.to_lowercase().contains("verif")))
            .then_some(true);

            // presentation 声明（S7）：整表快照自带宣告，宿主按声明广播
            // `todo_updated`（含后端分配的 todo id）。
            let todos = serde_json::to_value(&items)
                .ok()
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            Ok(finalize(json!({
                "oldTodos": old_todos,
                "newTodos": items,
                "verificationNudgeNeeded": verification_nudge_needed,
            }))
            .with_presentation(vec![ava_harness::tool::ToolPresentation::Todos { todos }]))
        })
    }
}

/// 解析原始 JSON 数组为 `TodoItem` 列表（id 置空，由 `assign_todo_ids` 统一分配）。
fn parse_todos(todos: &[Value]) -> Result<Vec<TodoItem>, String> {
    let mut items = Vec::with_capacity(todos.len());
    for t in todos {
        let content = t
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let active_form = t
            .get("activeForm")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let status = match t.get("status").and_then(Value::as_str).unwrap_or_default() {
            "in_progress" => TodoStatus::InProgress,
            "completed" => TodoStatus::Completed,
            _ => TodoStatus::Pending,
        };
        items.push(TodoItem {
            id: String::new(),
            content,
            active_form,
            status,
        });
    }
    Ok(items)
}

/// 为待办项分配稳定 id（尽力而为的身份保持）：与旧列表同 `content` 的项沿用旧 id，
/// 否则生成新 uuid。同一旧 id 只会被沿用一次（新列表含重复 content 时，多余项生成新
/// uuid，避免 id 重复）；content 变更视为新待办（生成新 id）。
fn assign_todo_ids(items: &mut [TodoItem], old: &[TodoItem]) {
    let mut used = vec![false; old.len()];
    for item in items.iter_mut() {
        if !item.id.is_empty() {
            continue;
        }
        item.id = old
            .iter()
            .enumerate()
            .find(|(i, o)| o.content == item.content && !used[*i])
            .map(|(i, o)| {
                used[i] = true;
                o.id.clone()
            })
            .unwrap_or_else(|| format!("todo-{}", uuid::Uuid::new_v4().simple()));
    }
}

/// 校验规则。
fn validate_todos(todos: &[TodoItem]) -> Result<(), String> {
    if todos.is_empty() {
        return Err(String::from("todos must not be empty"));
    }
    if todos.iter().any(|todo| todo.content.trim().is_empty()) {
        return Err(String::from("todo content must not be empty"));
    }
    if todos.iter().any(|todo| todo.active_form.trim().is_empty()) {
        return Err(String::from("todo activeForm must not be empty"));
    }
    Ok(())
}

/// 读取持久化列表；文件不存在视为空。
fn read_store(path: &std::path::Path) -> Result<Vec<TodoItem>, String> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let raw = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    serde_json::from_str::<Vec<TodoItem>>(&raw).map_err(|e| e.to_string())
}

/// 写入持久化列表（创建父目录）。
fn write_store(path: &std::path::Path, items: &[TodoItem]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let raw = serde_json::to_string_pretty(items).map_err(|e| e.to_string())?;
    std::fs::write(path, raw).map_err(|e| e.to_string())
}

#[cfg(test)]
#[path = "todo_tests.rs"]
mod tests;
