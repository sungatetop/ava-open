//! 团队工具（阶段 D）：`TeamTask*`、`Consensus*` 与 `TeamSendMessage`。
//!
//! 这些工具注入到**团队成员**的工具注册表（`RegistryScope::TeamMember`），使成员能：
//! - 操作团队任务看板（`tasks.json`）：写计划、建任务、更新、列表、认领、审核。
//! - 操作团队共识（`consensus.json`）：提交草案、审核、定稿、读取。
//! - 向指定成员发送定向消息（协调日志 `member_message` 条目，下轮黑板按观看者过滤渲染）。
//!
//! 关键设计：
//! - **独立命名空间**：`TeamTask*` / `Consensus*` 前缀，与主会话工具（swarm/task/
//!   worker/goal）完全隔离。团队成员不注入任何子智能体委派工具（编排
//!   SpawnAgent/Worker/TaskStatus 与广场专家 DelegateToExpert 等，见
//!   `build_registry` 的 `RegistryScope::Session` 门控）——智能体团队是程序化
//!   调度的多智能体协作，成员只能在当前团队内经任务板/共识协作，不得运行时
//!   委派团队之外的智能体。
//! - **身份注入而非自报**：每个工具持有该成员自己的 `member_id`（由调度器装配时传入），
//!   任务的 assignee/审核者、共识的提出者/审核者身份均由工具注入，模型**不能**伪造
//!   他人身份（如替他人认领任务、自证共识）。
//! - 工具共享同一 `AgentTeamStore`（`Clone`）：变更一律走 store 的读改写事务
//!   （`mutate_tasks` / `mutate_consensus`，持锁 load→改→save 原子化），并行成员
//!   同时变更任务板/共识不丢更新；任务带 `revision` 乐观锁（CAS），基于过期视图
//!   的更新/认领/审核被拒绝并提示重读看板（模型可自恢复）。
//!
//! 原生 [`AgentTool`] 形态（批次 B3）：取消令牌触发时立即返回 `cancelled` 标记，
//! 结果经 [`native_result`] 归一（`content` = `to_string()` + `details` 结构化）。
//!
//! 模块划分：任务看板工具见 [`task`]，共识工具见 [`consensus`]，定向消息见 [`message`]。

use std::sync::Arc;

use serde_json::Value;

use ava_harness::tool::{AgentTool, AgentToolResult};

use super::model::{TeamTask, TeamTaskStatus};
use super::store::AgentTeamStore;

/// 测试可见的通用依赖（`tools_tests` 经 `use super::*` 引用）。
#[cfg(test)]
use ava_providers::types::ToolCall;
#[cfg(test)]
use serde_json::json;
#[cfg(test)]
use tokio_util::sync::CancellationToken;

mod consensus;
mod message;
mod message_read;
mod task;

pub(crate) use consensus::{
    ConsensusConclude, ConsensusDraftWrite, ConsensusRead, ConsensusReview,
};
pub(crate) use message::TeamSendMessage;
pub(crate) use message_read::TeamMessageRead;
pub(crate) use task::{
    TeamTaskClaim, TeamTaskCreate, TeamTaskList, TeamTaskPlanWrite, TeamTaskReview, TeamTaskUpdate,
};

/// 团队动作通知通道：`(member_id, 动作描述)`。
///
/// 变更类团队工具执行成功后发送一条动作记录，由调度器泵入团队共享会话，
/// 让其他成员对任务板/共识变化有共同感知（而非依赖成员最终文本复述）。
pub type TeamActionTx = tokio::sync::mpsc::UnboundedSender<(String, String)>;

/// 成员消息载荷：`target_id` 为 `Some` 时是点对点定向消息，`None` 时是公共消息
/// （全员可见全文）。
///
/// 消息是**协调面事实**（区别于看板/共识的动作通知）：经独立通道由调度器泵入
/// 团队协调日志（`kind="member_message"`）并实时广播前端；目标成员在下一个轮转
/// 回合的黑板输入中看到全文，公共消息则全员在下一轮看到全文。
#[derive(Debug, Clone)]
pub struct MemberMessage {
    /// 发送成员 id（工具注入的调用者身份，模型不能伪造）。
    pub sender_id: String,
    /// 目标成员 id；`None` 表示公共消息（全员可见）。
    pub target_id: Option<String>,
    /// 消息正文。
    pub content: String,
}

/// 成员消息通道（`TeamSendMessage` 工具 → 调度器泵 → 协调日志）。
pub type TeamMessageTx = tokio::sync::mpsc::UnboundedSender<MemberMessage>;

/// 执行结果归一：`content` = `Value::to_string()`（模型面），`details` = 结构化 value（UI/日志面）。
fn native_result(value: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ava_providers::types::ContentBlock::Text {
            text: value.to_string(),
        }],
        details: value,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}

/// 生成任务/审核时间戳（毫秒字符串）。
fn now_ms() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().to_string())
        .unwrap_or_default()
}

/// 解析必填的 `expected_revision`（任务 CAS 乐观锁参数，取自最近一次 TeamTaskList）。
fn expected_revision(arguments: &Value, tool: &str) -> Result<u64, String> {
    arguments
        .get("expected_revision")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            format!("{tool}: missing `expected_revision`（先 TeamTaskList 获取任务及其 revision）")
        })
}

/// CAS 校验：任务当前 revision 与调用方所见一致，否则拒绝并提示重读看板。
fn check_revision(task: &TeamTask, expected: u64) -> Result<(), String> {
    if task.revision == expected {
        Ok(())
    } else {
        Err(format!(
            "任务 {} 已被他人更新（当前 revision {}，你提交的 expected_revision 为 {expected}），请重新 TeamTaskList 获取最新任务后再试",
            task.task_id, task.revision
        ))
    }
}

/// 任务状态的中文展示（动作通知用）。
fn status_str(status: TeamTaskStatus) -> &'static str {
    match status {
        TeamTaskStatus::Todo => "待办",
        TeamTaskStatus::InProgress => "进行中",
        TeamTaskStatus::Done => "已完成",
    }
}

/// 团队工具集合（供 `build_registry` 在 `TeamMember` 作用域注入）。
///
/// `member_id` 为当前成员的 id，用于身份注入（任务认领/审核、共识提出/审核）。
/// `roster` 为团队花名册摘要（`(member_id, 展示文本)`），用于分派校验与工具描述；
/// `actions` 为团队动作通知通道（变更经调度器泵入共享会话）；`messages` 为成员
/// 定向消息通道（`TeamSendMessage` 经调度器泵入协调日志）。
pub fn team_tools(
    store: AgentTeamStore,
    team_id: &str,
    member_id: &str,
    roster: Vec<(String, String)>,
    actions: TeamActionTx,
    messages: TeamMessageTx,
) -> Vec<Arc<dyn AgentTool>> {
    let base = TeamToolBase::scoped(
        store,
        team_id,
        member_id,
        roster,
        Some(actions),
        Some(messages),
    );
    vec![
        Arc::new(TeamTaskPlanWrite::new(base.clone())),
        Arc::new(TeamTaskCreate::new(base.clone())),
        Arc::new(TeamTaskUpdate::new(base.clone())),
        Arc::new(TeamTaskList::new(base.clone())),
        Arc::new(TeamTaskClaim::new(base.clone())),
        Arc::new(TeamTaskReview::new(base.clone())),
        Arc::new(TeamSendMessage::new(base.clone())),
        Arc::new(TeamMessageRead::new(base.clone())),
        Arc::new(ConsensusDraftWrite::new(base.clone())),
        Arc::new(ConsensusReview::new(base.clone())),
        Arc::new(ConsensusConclude::new(base.clone())),
        Arc::new(ConsensusRead::new(base)),
    ]
}

/// 团队工具共享基座：持有 store、team_id 与当前成员身份。
///
/// `roster` 非空时启用分派校验与花名册描述注入；`actions` 存在时变更动作
/// 泵入团队共享会话；`messages` 存在时允许发送成员定向消息。测试可用
/// [`TeamToolBase::new`]（无花名册、无通知、无消息通道）。
#[derive(Clone)]
pub(crate) struct TeamToolBase {
    store: AgentTeamStore,
    team_id: String,
    member_id: String,
    /// 团队花名册摘要：`(member_id, "name（role）：background")`。
    roster: Vec<(String, String)>,
    /// 团队动作通知通道（`None` 时不通知，测试用）。
    actions: Option<TeamActionTx>,
    /// 成员定向消息通道（`None` 时不可发送，测试用）。
    messages: Option<TeamMessageTx>,
}

impl TeamToolBase {
    fn scoped(
        store: AgentTeamStore,
        team_id: &str,
        member_id: &str,
        roster: Vec<(String, String)>,
        actions: Option<TeamActionTx>,
        messages: Option<TeamMessageTx>,
    ) -> Self {
        Self {
            store,
            team_id: team_id.to_string(),
            member_id: member_id.to_string(),
            roster,
            actions,
            messages,
        }
    }

    /// 测试辅助：无花名册、无通知、无消息通道的基座（生产装配一律走
    /// [`TeamToolBase::scoped`]）。
    #[cfg(test)]
    fn new(store: AgentTeamStore, team_id: &str, member_id: &str) -> Self {
        Self::scoped(store, team_id, member_id, Vec::new(), None, None)
    }

    /// 花名册 id 列表。
    fn roster_ids(&self) -> Vec<String> {
        self.roster.iter().map(|(id, _)| id.clone()).collect()
    }

    /// 花名册展示文本（供分派错误提示与工具描述）。
    fn roster_summary(&self) -> String {
        self.roster
            .iter()
            .map(|(id, text)| format!("- {id}: {text}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// 广播一条团队动作（通道关闭即运行结束，静默忽略）。
    fn notify_action(&self, action: String) {
        if let Some(tx) = &self.actions {
            let _ = tx.send((self.member_id.clone(), action));
        }
    }
}

#[cfg(test)]
#[path = "tools_tests.rs"]
mod tests;
