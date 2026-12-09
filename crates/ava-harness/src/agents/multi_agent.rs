//! 多智能体成员唤起端口 — 抽象「如何在宿主上发起一个成员回合」。
//!
//! `ava-agents` 不依赖 `ava-server`；通过 [`MultiAgentHost`] 端口由业务层注入
//! 实现，统一群聊唤醒 / 团队调度 / 编排执行三条唤起链路的入口契约。
//! 通用行为（并发上限、嵌套防护、审批器选择、事件路由）由宿主实现收敛，
//! 调用方只见端口。
//!
//! 与 [`SubAgentHost`](crate::agents::host::SubAgentHost) 的分工：`SubAgentHost` 抽象
//! 「运行一个嵌套 Agent 循环并取回最终结果」（阻塞至完成）；`MultiAgentHost`
//! 抽象「向一个既有会话提交一轮成员输入」（提交即返回，回合异步执行）。

use std::future::Future;
use std::pin::Pin;

/// 成员唤起来源（lane 标签）：宿主实现按 kind
/// 分流通用策略（并发上限 / 嵌套防护 / 事件路由的落点）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MemberKind {
    /// 常规唤起（用户交互 / 默认通道）。
    #[default]
    Default,
    /// 群聊唤醒（`GroupChatService` 批次唤醒链路）。
    GroupChat,
}

/// 成员唤起规格：向目标会话提交一轮输入的最小契约。
#[derive(Debug, Clone)]
pub struct MemberSpec {
    /// 目标会话 id（成员绑定的引擎会话）。
    pub session_id: String,
    /// 成员输入文本（唤起提示词）。
    pub text: String,
    /// 运行时覆盖模型（`provider:model` 或裸模型名；`None` 用会话默认）。
    pub model: Option<String>,
    /// 唤起来源 lane 标签（S6c：宿主按此分流通用策略）。
    pub kind: MemberKind,
}

/// 回合处置结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnDisposition {
    /// 启动了新回合。
    Started,
    /// 回合进行中，输入已作为插话入队；`item_id` 供撤回/编辑定位。
    Queued { item_id: String },
}

/// 成员唤起句柄：提交结果（不持有运行中的回合，回合生命周期归宿主）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnHandle {
    /// 目标会话 id。
    pub session_id: String,
    /// 提交处置：新回合 or 插话入队。
    pub disposition: TurnDisposition,
}

/// 多智能体成员唤起端口（由会话层实现；S6/A-6 三链路统一入口）。
///
/// 返回 `Pin<Box<dyn Future>>` 以兼容 `dyn MultiAgentHost` trait 对象用法
/// （RPITIT 不兼容 dyn），调用方对其 `.await` 即可。
pub trait MultiAgentHost: Send + Sync {
    /// 向 `spec.session_id` 提交一轮成员输入，提交即返回（回合异步执行）。
    ///
    /// 会话空闲 → 开新回合（`Started`）；会话繁忙 → 降级为 steering 插话
    /// （`Queued`）。目标会话不存在 / 装配失败时返回 `Err`。
    fn spawn_member<'a>(
        &'a self,
        spec: MemberSpec,
    ) -> Pin<Box<dyn Future<Output = Result<TurnHandle, String>> + Send + 'a>>;
}

#[cfg(test)]
#[path = "multi_agent_tests.rs"]
mod tests;