//! 会话内工作流工具：WorkflowSave（创建/更新命名工作流）+ WorkflowRun（启动）。
//!
//! 两者构成"创建 → 执行"闭环：模型经 [`WorkflowSaveTool`] 把程序 JSON 落盘到
//! `<workspace>/.ava/workflows/<name>.json`（保存前语义校验，保证可启动），再经
//! [`WorkflowRunTool`] 启动；进度经 `/ws/workflow/{run_id}` 推送，前端时间线从工具
//! 结果折叠出 `message.workflow`，以 WorkflowBranch 分支实时渲染。

use std::path::PathBuf;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};

use ava_workflow::WorkflowProgram;

use super::WorkflowService;

/// 结果归一：`content` = `Value::to_string()`（模型面），`details` = 结构化 value（UI/日志面）。
fn native_result(value: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text {
            text: value.to_string(),
        }],
        details: value,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}

/// 启动命名工作流工具。
pub struct WorkflowRunTool {
    /// 会话工作空间（命名工作流与 run 存储按工作区隔离）。
    workspace: PathBuf,
    /// 工作流服务（main 装配后经 `SessionService::attach_workflow` 回填共享）。
    service: Arc<WorkflowService>,
}

impl WorkflowRunTool {
    pub fn new(workspace: PathBuf, service: Arc<WorkflowService>) -> Self {
        Self { workspace, service }
    }
}

/// 创建/更新命名工作流工具。
pub struct WorkflowSaveTool {
    /// 会话工作空间（命名工作流按工作区隔离）。
    workspace: PathBuf,
}

impl WorkflowSaveTool {
    pub fn new(workspace: PathBuf) -> Self {
        Self { workspace }
    }
}

impl AgentTool for WorkflowSaveTool {
    fn definition(&self) -> ToolDefinition {
        let program_desc = [
            "工作流程序对象（WorkflowProgram）。必填：name（文件名，如 `code-review`）、",
            "steps（步骤数组）。可选：description、when_to_use、declared_phases、",
            "max_concurrency（缺省 3，1..=16）、budget_total_output_tokens、returns（指向某步骤 id）。",
            "steps 各项按 kind 区分：",
            "· {kind:\"phase\", title} 阶段切换；{kind:\"log\", message} 日志；",
            "· {kind:\"agent\", id, prompt, agent_type?, model?, max_turns?, max_tokens?} 单个 agent 调用",
            "  （agent_type 缺省 worker=全量工具，可写文件；explore/plan=只读）；",
            "· {kind:\"parallel\", steps} 静态并行组；{kind:\"fanout\", items_path, step} 按数组扇出；",
            "· {kind:\"pipeline\", stages, items_path?} 顺序流水；",
            "· {kind:\"switch\", value_path, cases, default?} 确定性分支；",
            "· {kind:\"while\", until:{path, expect}, max_iterations, body} 受限循环。",
            "模板占位符：{{args.键}} 入参、{{步骤id}} 引用该步骤输出、{{prev}} pipeline 上一 stage、",
            "{{item}} fanout/pipeline 当前项。agent 步骤带 id 才能被后续模板与 returns 引用。",
        ]
        .join("");
        ToolDefinition {
            name: "WorkflowSave".into(),
            description: Some(
                "创建或更新工作区的命名工作流（`<workspace>/.ava/workflows/<name>.json`），\
                 保存前做完整校验（结构 + 步骤 id 唯一性 + returns 指向），保证保存后即可用 \
                 WorkflowRun 启动。program.name 即文件名，同名文件直接覆盖（更新语义）。"
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "program": {
                        "type": "object",
                        "description": program_desc,
                        "additionalProperties": true
                    }
                },
                "required": ["program"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        // 写入范围限于 `<workspace>/.ava/workflows/`（service 层校验名称与语义），无需审批。
        ToolMetadata {
            risk_level: "low".into(),
            requires_approval: false,
            category: "agent".into(),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let workspace = self.workspace.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let program_value = arguments
                .get("program")
                .ok_or_else(|| ToolFailure::message("缺少 program（工作流程序对象）"))?
                .as_object()
                .ok_or_else(|| ToolFailure::message("program 必须是对象（WorkflowProgram）"))?;
            let program: WorkflowProgram =
                serde_json::from_value(Value::Object(program_value.clone()))
                    .map_err(|e| ToolFailure::message(format!("program 结构非法：{e}")))?;
            let path =
                WorkflowService::save_named(&workspace, &program).map_err(ToolFailure::message)?;
            Ok(native_result(json!({
                "ok": true,
                "name": program.name,
                "path": path.to_string_lossy(),
                "hint": "已保存；用 WorkflowRun（named=该 name）即可启动",
            })))
        })
    }
}

impl AgentTool for WorkflowRunTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "WorkflowRun".into(),
            description: Some(
                "启动工作区内的命名工作流（`<workspace>/.ava/workflows/<name>.json`，脚本式\
                 确定性多智能体编排）。工作流后台执行并立即返回 run 标识；进度经工作流事件流\
                 推送，用户可在时间线的工作流分支中实时查看。args 为工作流入参对象（工作流\
                 模板经 `{{args.键}}` 引用，可选）。"
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "named": {
                        "type": "string",
                        "description": "命名工作流名（不含 .json 后缀，如 `code-review`）"
                    },
                    "args": {
                        "type": "object",
                        "description": "可选：工作流入参（键值对）",
                        "additionalProperties": true
                    }
                },
                "required": ["named"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        // 与 SpawnAgent / Worker 同类：启动后台编排任务，不直接落盘，无需审批。
        ToolMetadata {
            risk_level: "low".into(),
            requires_approval: false,
            category: "agent".into(),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let workspace = self.workspace.clone();
        let service = Arc::clone(&self.service);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let named = arguments["named"]
                .as_str()
                .ok_or_else(|| ToolFailure::message("缺少 named（命名工作流名）"))?
                .to_string();
            let run_args = arguments.get("args").cloned().unwrap_or_else(|| json!({}));
            let program = match WorkflowService::load_named(&workspace, &named) {
                Ok(program) => program,
                Err(error) => {
                    // 列出可用命名工作流，帮助模型自行纠正（名称拼写 / 大小写等）。
                    let available = WorkflowService::list_named(&workspace)
                        .into_iter()
                        .map(|w| w.name)
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(ToolFailure::message(if available.is_empty() {
                        format!(
                            "命名工作流 `{named}` 加载失败：{error}（当前工作区没有可用工作流）"
                        )
                    } else {
                        format!("命名工作流 `{named}` 加载失败：{error}（可用：{available}）")
                    }));
                }
            };
            let state = service
                .launch(&workspace, program, run_args, None)
                .map_err(ToolFailure::message)?;
            Ok(native_result(json!({
                "ok": true,
                "run_id": state.run_id,
                "name": state.name,
                "status": state.status,
                "description": state.description,
                "started_at": state.started_at,
            })))
        })
    }
}

#[cfg(test)]
#[path = "tool_tests.rs"]
mod tests;
