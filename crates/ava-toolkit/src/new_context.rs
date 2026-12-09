//! `NewContext` 工具 — 整窗切换请求（handoff note 载体）。
//!
//! 让 Agent 在同一会话内主动开启全新上下文窗口：唯一携带物是自撰的结构化
//! 交接笔记（六段：Intent & Corrections / Context / Completed Work / Active
//! Work / Language / Next）+ 可选工作集文件清单。真实执行由 server 交互分支
//! 完成（参数卫生校验 → 登记 `pending_handoff` 槽 → 正常工具结果返回，run
//! 不终止；批后由宿主 `prepare_next_turn` 提交边界，同一 run 的下一次模型
//! 请求落新窗，见 `docs/ava-server/design/ava-context-window-switch-design.md` §5）；
//! 本实现仅作为 schema 载体 + 安全兜底（无引擎时返回「不可用」）。
//!
//! 免审批（low risk + requires_approval false）：切换不产生外部副作用，且
//! 切换前全史永久保留在 transcript 可审计。

use serde_json::{json, Value};

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::ToolCall;
use ava_harness::tools::ToolMetadata;
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

use crate::native::finalize;

/// 交接笔记长度上限（字符；约 2k token，防笔记本身成为新的上下文负担）。
pub const NEW_CONTEXT_NOTE_MAX_CHARS: usize = 8_000;
/// 工作集文件清单上限（下窗优先重开的文件；冷启动成本约束）。
pub const NEW_CONTEXT_FILES_MAX: usize = 9;

/// 整窗切换工具（schema 载体，无状态）。
pub struct NewContext;

impl NewContext {
    pub fn new() -> Self {
        Self
    }
}

impl Default for NewContext {
    fn default() -> Self {
        Self
    }
}

/// 参数卫生校验：`summary` 非空且不超限；`files` 每项非空字符串，去重保序
/// 后不超 [`NEW_CONTEXT_FILES_MAX`]。失败返回可直接回写模型的错误文本
/// （is_error 工具结果，模型可修正重试；受理即生效前最后一道防线）。
pub fn validate_new_context_args(args: &Value) -> Result<(String, Vec<String>), String> {
    let note = args
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if note.is_empty() {
        return Err("summary is required: write the handoff note before switching \
                    (empty notes leave the next window without task context)"
            .to_string());
    }
    if note.chars().count() > NEW_CONTEXT_NOTE_MAX_CHARS {
        return Err(format!(
            "summary is too long ({} chars, max {NEW_CONTEXT_NOTE_MAX_CHARS}): keep the note \
             under 600 words and move detail into files it references",
            note.chars().count()
        ));
    }
    let empty = Vec::new();
    let raw_files = args.get("files").and_then(Value::as_array).unwrap_or(&empty);
    if raw_files.len() > NEW_CONTEXT_FILES_MAX {
        return Err(format!(
            "files has {} entries, max {NEW_CONTEXT_FILES_MAX}: keep the working set to the \
             files needed to resume",
            raw_files.len()
        ));
    }
    let mut files: Vec<String> = Vec::with_capacity(raw_files.len());
    for entry in raw_files {
        let Some(path) = entry.as_str().map(str::trim) else {
            return Err("files entries must be strings".to_string());
        };
        if path.is_empty() {
            return Err("files entries must be non-empty paths".to_string());
        }
        if !files.iter().any(|f| f == path) {
            files.push(path.to_string());
        }
    }
    Ok((note, files))
}

impl AgentTool for NewContext {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "NewContext".into(),
            description: Some(
                "Start a fresh context window, carrying forward only a handoff note you write. \
                 The next window sees the system prompt, the current workspace state, and that \
                 note - nothing else from this conversation. A well-timed switch preserves \
                 focus; a premature one permanently drops context you still need.\n\n\
                 Call NewContext when:\n\
                 - The user starts a new, substantially different task in this session, and the \
                 prior task is wrapped up or its outcome is durable on disk.\n\
                 - Research or exploration has concluded, the findings are stable, and \
                 substantial execution remains (the findings stay in the note; execution gets a \
                 full-quality window).\n\
                 - An implementation milestone is finished and verified, and a distinct next \
                 phase remains.\n\
                 - Failed attempts and dead hypotheses are piling up, and restarting from \
                 confirmed facts would reason more cleanly than continuing this thread.\n\n\
                 Do NOT call it when:\n\
                 - You still need raw outputs, exact errors, code, or line references from this \
                 window in the next few steps.\n\
                 - Only a small, focused edit or verification is left.\n\
                 - The next window would have to rediscover search, reading, or debugging that \
                 is still useful here.\n\n\
                 Before calling: check GetContextRemaining, and make sure important state is \
                 durable (written to files) - the note carries only what cannot be recovered \
                 from disk.\n\n\
                 Call it at a clean boundary: your latest action has an observed result and no \
                 tool call is in flight. Never switch mid-step, never batch it with other \
                 tools that later steps depend on. The switch takes effect on your next \
                 request: the raw conversation is replaced by the note, the run continues \
                 seamlessly, and you resume the task from the note's Next section."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "summary": {
                        "type": "string",
                        "description": "Structured handoff note (<=600 words, telegraphic). \
                            Sections: 1) Intent & Corrections - the current user goal and any \
                            user feedback/corrections verbatim; 2) Context - conclusions and \
                            key references (file paths, line numbers, config keys, commands, \
                            URLs), including failed approaches that must not be retried; \
                            3) Completed Work; 4) Active Work - the exact in-progress step and \
                            unresolved state; 5) Language; 6) Next - remaining tasks in order. \
                            Priority: user corrections > active work and errors > next steps > \
                            completed. Exclude anything recoverable from disk.",
                    },
                    "files": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Up to 9 file paths to re-open first in the next window \
                            (files with in-progress work before files needed by later steps).",
                    },
                },
                "required": ["summary"],
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("interactive")
    }

    fn execute(
        &self,
        _call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        // 真实逻辑由 server 交互分支处理（校验 → 登记 pending → 批后提交）；
        // 本实现仅作为 schema 载体（不会被真正执行到；兜底返回「不可用」）。
        Box::pin(async move {
            Ok(finalize(json!({
                "switched": false,
                "error": "context switching isn't available in this surface"
            })))
        })
    }
}

#[cfg(test)]
#[path = "new_context_tests.rs"]
mod tests;
