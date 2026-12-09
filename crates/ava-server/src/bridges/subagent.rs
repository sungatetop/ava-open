//! 子代理事件合成（M9b 桥投影层，设计 `docs/ava-server/modules/subagent/ava-m9-subagent-design.md` §4.2）。
//!
//! 事件与前端 `ava-app/src/types/engine.ts` 契约 **1:1**（`SessionEvent` 子代理族：
//! `subagent_started` / `subagent_progress` / `subagent_done` / `task_created` /
//! `task_end`，`tag = "type"` snake_case）。
//!
//! 发射点分工：
//! - **边界识别**（本模块）：主 run 事件流中识别编排工具（SpawnAgent / Worker /
//!   DelegateToExpert）的 `ToolExecutionStart` → `subagent_started`。完成/任务
//!   事件不再由工具名派生——改由工具结果 **presentation 声明**（harness
//!   [`ava_harness::tool::ToolPresentation`]）经 sink 通用机制发射（S7 退役）；
//! - `subagent_progress` 由子代理宿主的进度回调直接发射（经 [`super::super::subagent::SubagentWiring`] 注入）。

use std::sync::Arc;

use crate::session_run::SessionEvent;

/// 子代理族领域事件发射端口（M7 `ApprovalEmitter` 同款注入式闭包）。
pub type SubagentEmitter = Arc<dyn Fn(&SessionEvent) + Send + Sync>;

/// 视为子代理委派的编排工具名。
const ORCHESTRATION_TOOLS: &[&str] = &["SpawnAgent", "Worker", "DelegateToExpert"];

/// 工具开始事件 → 子代理开始事件合成：识别编排工具边界并发射 `subagent_started`。
///
/// 纯函数式合成，无状态；完成/任务事件走 presentation 声明（见模块文档）。
pub fn emit_subagent_started(tool_name: &str, emitter: &SubagentEmitter) {
    if ORCHESTRATION_TOOLS.contains(&tool_name) {
        emitter(&SessionEvent::SubagentStarted {
            label: tool_name.to_string(),
        });
    }
}

#[cfg(test)]
#[path = "subagent_tests.rs"]
mod tests;
