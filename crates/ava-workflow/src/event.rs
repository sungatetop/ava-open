//! 进度事件契约（独立于 orchestration 事件通道）。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{AgentRunResult, PhaseDecl, RunStatus};

/// 工作流进度事件。所有事件携带 `run_id` 支持多 run 并发路由。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkflowEvent {
    RunStarted {
        run_id: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        declared_phases: Vec<PhaseDecl>,
    },
    PhaseStarted {
        run_id: String,
        phase: String,
    },
    PhaseDone {
        run_id: String,
        phase: String,
    },
    AgentStarted {
        run_id: String,
        seq: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        phase: Option<String>,
    },
    AgentProgress {
        run_id: String,
        seq: u64,
        #[serde(default)]
        token_count: u64,
        #[serde(default)]
        tool_count: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_tool: Option<String>,
    },
    AgentDone {
        run_id: String,
        seq: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        phase: Option<String>,
        result: AgentRunResult,
    },
    Log {
        run_id: String,
        message: String,
    },
    RunDone {
        run_id: String,
        status: RunStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        return_value: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

impl WorkflowEvent {
    pub fn run_id(&self) -> &str {
        match self {
            WorkflowEvent::RunStarted { run_id, .. }
            | WorkflowEvent::PhaseStarted { run_id, .. }
            | WorkflowEvent::PhaseDone { run_id, .. }
            | WorkflowEvent::AgentStarted { run_id, .. }
            | WorkflowEvent::AgentProgress { run_id, .. }
            | WorkflowEvent::AgentDone { run_id, .. }
            | WorkflowEvent::Log { run_id, .. }
            | WorkflowEvent::RunDone { run_id, .. } => run_id,
        }
    }
}
