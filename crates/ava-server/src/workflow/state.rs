//! 工作流运行态视图（RunState）与事件归约（reducer）。
//!
//! 运行态不入引擎（见设计文档 §5）：由集成层从 [`ava_workflow::WorkflowEvent`]
//! 归约而来，作为 GET 查询响应与 `state.json` 终态落盘的权威形态。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use ava_workflow::{AgentRunResult, PhaseDecl, RunStatus, WorkflowEvent};

/// run 运行态状态（引擎终态 + 运行中）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStateStatus {
    Running,
    Completed,
    Failed,
    Killed,
}

/// 单个 agent 调用的运行态视图。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentStateView {
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    /// `running` / `ok` / `skipped` / `dead`。
    pub status: String,
    #[serde(default)]
    pub token_count: u64,
    #[serde(default)]
    pub tool_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// 工作流 run 运行态（事件归约产物；终态写 `state.json`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunState {
    pub run_id: String,
    pub name: String,
    /// 归属工作空间（canonical 路径文本；列表按工作区过滤）。
    pub workspace: String,
    pub status: RunStateStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declared_phases: Vec<PhaseDecl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_phase: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phases_done: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<AgentStateView>,
    /// 最近日志（`Log` 事件，上限 50 条）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub logs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub return_value: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub started_at: String,
    pub updated_at: String,
}

impl RunState {
    /// 启动时刻的初始运行态（`RunStarted` 归约前的前置视图）。
    pub fn new(run_id: &str, program: &ava_workflow::WorkflowProgram, workspace: &str) -> Self {
        let now = chrono::Utc::now().to_rfc3339();
        Self {
            run_id: run_id.to_string(),
            name: program.name.clone(),
            workspace: workspace.to_string(),
            status: RunStateStatus::Running,
            description: program.description.clone(),
            declared_phases: program.declared_phases.clone(),
            current_phase: None,
            phases_done: Vec::new(),
            agents: Vec::new(),
            logs: Vec::new(),
            return_value: None,
            error: None,
            started_at: now.clone(),
            updated_at: now,
        }
    }
}

/// 事件归约：将单个 [`WorkflowEvent`] 应用到运行态（纯函数，幂等无外部输入）。
pub fn apply_event(state: &mut RunState, event: &WorkflowEvent) {
    match event {
        WorkflowEvent::RunStarted {
            name,
            description,
            declared_phases,
            ..
        } => {
            state.name = name.clone();
            state.description = description.clone();
            state.declared_phases = declared_phases.clone();
            state.status = RunStateStatus::Running;
        }
        WorkflowEvent::PhaseStarted { phase, .. } => {
            state.current_phase = Some(phase.clone());
        }
        WorkflowEvent::PhaseDone { phase, .. } => {
            if !state.phases_done.iter().any(|done| done == phase) {
                state.phases_done.push(phase.clone());
            }
            if state.current_phase.as_deref() == Some(phase.as_str()) {
                state.current_phase = None;
            }
        }
        WorkflowEvent::AgentStarted {
            seq, label, phase, ..
        } => {
            state.agents.push(AgentStateView {
                seq: *seq,
                label: label.clone(),
                phase: phase.clone(),
                status: "running".to_string(),
                token_count: 0,
                tool_count: 0,
                last_tool: None,
                detail: None,
            });
        }
        WorkflowEvent::AgentProgress {
            seq,
            token_count,
            tool_count,
            last_tool,
            ..
        } => {
            if let Some(agent) = state.agents.iter_mut().rev().find(|a| a.seq == *seq) {
                agent.token_count = *token_count;
                agent.tool_count = *tool_count;
                if let Some(tool) = last_tool {
                    agent.last_tool = Some(tool.clone());
                }
            }
        }
        WorkflowEvent::AgentDone {
            seq,
            label,
            phase,
            result,
            ..
        } => {
            let (status, detail) = match result {
                AgentRunResult::Ok { .. } => ("ok", None),
                AgentRunResult::Skipped => ("skipped", None),
                AgentRunResult::Dead { reason, detail } => {
                    let text = match detail {
                        Some(d) => format!("{reason}: {d}"),
                        None => reason.to_string(),
                    };
                    ("dead", Some(text))
                }
            };
            // 重放命中只发 AgentDone（无前置 AgentStarted），此处兜底建视图。
            match state.agents.iter_mut().rev().find(|a| a.seq == *seq) {
                Some(agent) => {
                    agent.status = status.to_string();
                    agent.detail = detail;
                    if let Some(l) = label {
                        agent.label = Some(l.clone());
                    }
                    if let Some(p) = phase {
                        agent.phase = Some(p.clone());
                    }
                }
                None => state.agents.push(AgentStateView {
                    seq: *seq,
                    label: label.clone(),
                    phase: phase.clone(),
                    status: status.to_string(),
                    token_count: 0,
                    tool_count: 0,
                    last_tool: None,
                    detail,
                }),
            }
        }
        WorkflowEvent::Log { message, .. } => {
            state.logs.push(message.clone());
            if state.logs.len() > MAX_LOGS {
                let drop = state.logs.len() - MAX_LOGS;
                state.logs.drain(..drop);
            }
        }
        WorkflowEvent::RunDone {
            status,
            return_value,
            error,
            ..
        } => {
            state.status = match status {
                RunStatus::Completed => RunStateStatus::Completed,
                RunStatus::Failed => RunStateStatus::Failed,
                RunStatus::Killed => RunStateStatus::Killed,
            };
            state.return_value = return_value.clone();
            state.error = error.clone();
            state.current_phase = None;
        }
    }
}

/// 日志环形上限。
const MAX_LOGS: usize = 50;

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
