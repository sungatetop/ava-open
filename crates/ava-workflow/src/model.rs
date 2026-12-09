//! 执行程序数据模型（serde 权威源）。
//!
//! [`WorkflowProgram`] 是静态步骤树：相同程序 + 相同 `args` → 相同执行序列与 journal key。
//! 数据流经模板占位符（`{{path}}` / `{{prev}}` / `{{item}}`）引用已注册输出，求值为纯函数。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// 执行程序：静态步骤序列（树形，天然无环）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowProgram {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_to_use: Option<String>,
    /// 阶段声明（仅供 UI 预展示；实际阶段由步骤树中的 `Phase` 步骤驱动）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declared_phases: Vec<PhaseDecl>,
    pub steps: Vec<Step>,
    /// 并发上限（缺省 3，执行时钳制到 1..=16）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrency: Option<u32>,
    /// 整 run 输出 token 预算（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_total_output_tokens: Option<u64>,
    /// 返回值来源：指向某个已注册步骤 id；缺省返回 `Null`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub returns: Option<String>,
}

/// 阶段声明。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhaseDecl {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// 步骤：数据驱动的声明形态（phase / log / agent / parallel / pipeline / workflow）。控制步骤（Switch/While）的条件仅依赖已注册输出，保证确定性。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Step {
    /// 阶段切换：结束当前阶段（发 `PhaseDone`）并进入新阶段（发 `PhaseStarted`）。
    Phase {
        id: Option<String>,
        title: String,
    },
    /// 日志：模板渲染后发 `Log` 事件。
    Log { message: String },
    /// 单个 agent 调用。
    Agent(AgentStep),
    /// 静态并行组：子步骤并发执行，全部完成后继续。
    Parallel { id: Option<String>, steps: Vec<Step> },
    /// 动态扇出：从 `outputs[items_path]` 取数组，对每项实例化 agent 步骤并发执行。
    /// 模板内可用 `{{item}}` / `{{item.field}}` 引用当前项。
    FanOut {
        id: Option<String>,
        items_path: String,
        step: AgentStep,
    },
    /// 顺序流水：每项依序过各 stage；`{{prev}}` 引用上一 stage 输出（首 stage 为当前项，
    /// 无 items_path 时为 Null），`{{item}}` 引用当前项（无 items_path 时不可用）。
    Pipeline {
        id: Option<String>,
        items_path: Option<String>,
        stages: Vec<AgentStep>,
    },
    /// 确定性分支：按 `outputs[value_path]` 的标量值（字符串原样 / 数字布尔取 JSON 文本）
    /// 选择 `cases` 分支；未命中且无 default 时为空操作。
    Switch {
        id: Option<String>,
        value_path: String,
        cases: BTreeMap<String, Vec<Step>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<Vec<Step>>,
    },
    /// 受限循环：每次迭代执行 `body`，`until.path` 求值等于 `expect`（或路径未知）即退出，
    /// 最多 `max_iterations` 次。循环体内步骤 id 每次迭代覆盖注册（循环局部约定）。
    While {
        id: Option<String>,
        until: UntilCond,
        max_iterations: u32,
        body: Vec<Step>,
    },
}

/// agent 步骤（模板展开后经端口派发）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentStep {
    /// 输出寄存键（`outputs[id]`，供后续模板与 `returns` 引用）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<u32>,
    /// JSON Schema（可选校验；当前引擎仅校验「有 schema 时输出须为 JSON 对象」）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_output: Option<Value>,
    /// 展示标签（仅事件展示，不参与 journal key）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// 所属阶段（缺省取当前 `Phase`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    /// 隔离模式（`"worktree"`；由宿主实现解释）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation: Option<String>,
}

/// 循环退出条件：`outputs[path]` 求值等于 `expect` 即退出。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UntilCond {
    pub path: String,
    pub expect: Value,
}

/// agent 调用参数（模板展开后传给 [`crate::AgentRunner`]）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentRunParams {
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_output: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation: Option<String>,
}

/// agent 调用结果三态（Ok / Error / Dead）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentRunResult {
    Ok {
        output: Value,
        #[serde(default)]
        output_tokens: u64,
        #[serde(default)]
        token_count: u64,
        #[serde(default)]
        tool_count: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    Skipped,
    Dead {
        reason: DeadReason,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
}

/// 失败原因分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeadReason {
    NoStructuredOutput,
    InvalidStructuredOutput,
    RunnerThrew,
    WorktreeFailed,
    Unknown,
}

impl std::fmt::Display for DeadReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            DeadReason::NoStructuredOutput => "no-structured-output",
            DeadReason::InvalidStructuredOutput => "invalid-structured-output",
            DeadReason::RunnerThrew => "runner-threw",
            DeadReason::WorktreeFailed => "worktree-failed",
            DeadReason::Unknown => "unknown",
        };
        f.write_str(text)
    }
}

/// run 终态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Completed,
    Failed,
    Killed,
}

impl WorkflowProgram {
    /// 语义校验：步骤 id 唯一、While 迭代上限 ≥1、returns 指向已注册 id。
    pub fn validate(&self) -> Result<(), crate::WorkflowError> {
        let mut ids = Vec::new();
        collect_ids(&self.steps, &mut ids);
        for (i, id) in ids.iter().enumerate() {
            if ids[..i].contains(id) {
                return Err(crate::WorkflowError::InvalidProgram(format!(
                    "duplicate step id `{id}`"
                )));
            }
        }
        if !has_while_ok(&self.steps) {
            return Err(crate::WorkflowError::InvalidProgram(
                "while max_iterations must be >= 1".to_string(),
            ));
        }
        if let Some(returns) = &self.returns {
            if !ids.iter().any(|id| id == returns) {
                return Err(crate::WorkflowError::InvalidProgram(format!(
                    "returns points to unknown step id `{returns}`"
                )));
            }
        }
        Ok(())
    }
}

fn collect_ids(steps: &[Step], ids: &mut Vec<String>) {
    for step in steps {
        match step {
            Step::Phase { id, .. } | Step::Parallel { id, .. } => {
                if let Some(id) = id {
                    ids.push(id.clone());
                }
            }
            Step::Log { .. } => {}
            Step::Agent(agent) => {
                if let Some(id) = &agent.id {
                    ids.push(id.clone());
                }
            }
            Step::FanOut { id, step, .. } => {
                if let Some(id) = id {
                    ids.push(id.clone());
                }
                if let Some(id) = &step.id {
                    ids.push(id.clone());
                }
            }
            Step::Pipeline { id, stages, .. } => {
                if let Some(id) = id {
                    ids.push(id.clone());
                }
                for stage in stages {
                    if let Some(id) = &stage.id {
                        ids.push(id.clone());
                    }
                }
            }
            Step::Switch { id, cases, default, .. } => {
                if let Some(id) = id {
                    ids.push(id.clone());
                }
                for branch in cases.values().map(Vec::as_slice).chain(default.as_deref()) {
                    collect_ids(branch, ids);
                }
            }
            Step::While { id, body, .. } => {
                if let Some(id) = id {
                    ids.push(id.clone());
                }
                collect_ids(body, ids);
            }
        }
    }
}

fn has_while_ok(steps: &[Step]) -> bool {
    steps.iter().all(|step| match step {
        Step::Parallel { steps, .. } => has_while_ok(steps),
        Step::Switch { cases, default, .. } => cases
            .values()
            .map(Vec::as_slice)
            .chain(default.as_deref())
            .all(has_while_ok),
        Step::While { max_iterations, body, .. } => {
            *max_iterations >= 1 && has_while_ok(body)
        }
        _ => true,
    })
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
