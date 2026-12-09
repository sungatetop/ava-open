//! 会话内编排工具：OrchestrationRun（发现已发布编排 + 调用运行）。
//!
//! 对齐 Dify「App 发布后可被调用」语义：主 Agent 经 `list_published` 发现
//! 当前工作区的已发布编排（id/名称/描述/版本/输入模式），经 `run` 以
//! blocking 模式运行发布快照图（draft 编辑不影响已发布版本）。
//!
//! 编排域隔离：本工具列入 [`crate::orchestration::turn::ORCHESTRATION_BLOCKED_TOOLS`]，
//! 编排节点默认工具面不可见（杜绝编排→编排递归），仅主 Agent 会话注册。

use std::path::PathBuf;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};

use super::service::OrchestrationService;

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

/// 发现/调用已发布编排工具（主 Agent 侧）。
pub struct OrchestrationRunTool {
    /// 会话工作空间（已发布编排按工作区隔离；list_published 以此为界）。
    workspace: PathBuf,
    /// 编排服务（invoke 运行发布快照图；main 装配后经 attach 回填弱引用）。
    service: Arc<OrchestrationService>,
}

impl OrchestrationRunTool {
    pub fn new(workspace: PathBuf, service: Arc<OrchestrationService>) -> Self {
        Self { workspace, service }
    }
}

/// 会话摘要 → 工具发现条目（纯函数便于单测）。
fn published_entry(s: &super::model::SessionSummary) -> Value {
    let publish = s.publish.as_ref();
    json!({
        "id": s.id,
        "name": s.name,
        "description": s.description,
        "version": publish.map(|p| p.version),
        "published_at": publish.map(|p| p.published_at.clone()),
        "input_schema": publish.map(|p| p.input_schema.clone()),
    })
}

impl AgentTool for OrchestrationRunTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "OrchestrationRun".into(),
            description: Some(
                "发现并调用已发布的智能体编排（可视化 DAG 工作流）。\
                 mode=list_published 列出当前工作区已发布编排（含 id/名称/描述/版本/\
                 输入模式 input_schema，可据此判断各编排的用途与入参）；\
                 mode=run 调用指定编排：id 为编排 id，inputs 键值对须匹配其 \
                 input_schema 声明的变量（text 为字符串，image 为本地图片路径或路径\
                 数组）；input_schema 中自动提取自输入节点的参数（发布时识别的 \
                 text_input/file/image）同样经 inputs 传入，未提供时用编排内默认值。\
                 调用以 blocking 模式运行已发布版本并返回终态结果。"
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "mode": {
                        "type": "string",
                        "enum": ["list_published", "run"],
                        "description": "list_published=列出已发布编排；run=调用指定编排"
                    },
                    "id": {
                        "type": "string",
                        "description": "run 必填：编排 id（来自 list_published）"
                    },
                    "inputs": {
                        "type": "object",
                        "description": "run 可选：编排入参（键须匹配 input_schema 声明的变量）",
                        "additionalProperties": true
                    }
                },
                "required": ["mode"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        // 只读发现 + 运行已发布版本（发布本身即用户确认的调用入口），无落盘。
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
            match arguments["mode"].as_str() {
                Some("list_published") => {
                    let sessions = service
                        .list_published(&workspace)
                        .await
                        .map_err(ToolFailure::message)?;
                    let items: Vec<Value> = sessions.iter().map(published_entry).collect();
                    Ok(native_result(json!({
                        "ok": true,
                        "count": items.len(),
                        "orchestrations": items,
                    })))
                }
                Some("run") => {
                    let id = arguments["id"]
                        .as_str()
                        .ok_or_else(|| {
                            ToolFailure::message("缺少 id（编排 id，来自 list_published）")
                        })?
                        .to_string();
                    let inputs = arguments.get("inputs").cloned().unwrap_or(Value::Null);
                    let run = service
                        .invoke(&id, inputs)
                        .await
                        .map_err(ToolFailure::message)?;
                    // 有声明输出时输出合并后的 {name: value} 结构化结果（Agent 消费
                    // 契约，对齐 Dify workflow outputs）；无声明回退节点全量输出 map。
                    let structured = run.structured_outputs();
                    let outputs = if structured.is_empty() {
                        Value::Object(run.node_outputs.clone().into_iter().collect())
                    } else {
                        Value::Object(structured)
                    };
                    Ok(native_result(json!({
                        "ok": true,
                        "run_id": run.run_id,
                        "status": run.status,
                        "outputs": outputs,
                        "usage": run.usage,
                    })))
                }
                other => Err(ToolFailure::message(format!(
                    "未知 mode: {}（可选 list_published / run）",
                    other.unwrap_or("<missing>")
                ))),
            }
        })
    }
}

#[cfg(test)]
#[path = "tool_tests.rs"]
mod tests;
