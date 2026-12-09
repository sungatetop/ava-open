//! 宿主业务交互端口 — 与工具放行无关的业务态回调（提问 / 计划审批 /
//! 目录授权 / 会话上下文 / 观察埋点）。
//!
//! 实现方为业务层（ava-server 会话层与 cli）；工具层不感知宿主细节。

use async_trait::async_trait;
use serde_json::Value;

/// 提问回调（无人值守时业务层转为 Inbox item）。
///
/// `schema` 为提问工具的参数 schema（`AskUserQuestion` 的 arguments.schema），
/// `tool_call_id` 用于业务层回填回答时关联原始工具调用。
#[async_trait]
pub trait QuestionAsker: Send + Sync {
    async fn ask(&self, message: &str, schema: &Value, tool_call_id: &str) -> String;
}

/// 计划批准后采用的执行模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanMode {
    /// 逐步询问：批准后每次写操作仍询问用户。
    Interactive,
    /// 全权执行：批准后按计划直接执行，不再逐次询问。
    Auto,
}

impl PlanMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            PlanMode::Interactive => "interactive",
            PlanMode::Auto => "auto",
        }
    }
}

/// 计划评审裁决（对齐 onion `PlanVerdict` / dsh plan-mode 三分支）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanVerdict {
    /// 用户批准：退出 plan 模式，按所选执行模式实施计划。
    Approve,
    /// 用户拒绝：保持 plan 模式，反馈意见回模型修订（工具结果为失败）。
    KeepPlanning,
    /// 用户关闭评审 / 无响应：保持 plan 模式，结束本回合等待用户下一条消息。
    Dismissed,
}

/// 计划审批决策。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanDecision {
    pub verdict: PlanVerdict,
    /// 批准后采用的执行模式；`None` 时由调用方采用默认（Interactive）。
    pub mode: Option<PlanMode>,
    /// 拒绝时的用户反馈（供模型修订计划）。
    pub feedback: Option<String>,
}

impl PlanDecision {
    /// 批准，采用默认逐步询问模式。
    pub fn approved() -> Self {
        Self { verdict: PlanVerdict::Approve, mode: None, feedback: None }
    }

    /// 批准并指定执行模式。
    pub fn approved_with(mode: PlanMode) -> Self {
        Self { verdict: PlanVerdict::Approve, mode: Some(mode), feedback: None }
    }

    /// 拒绝，附用户反馈。
    pub fn rejected(feedback: Option<String>) -> Self {
        Self { verdict: PlanVerdict::KeepPlanning, mode: None, feedback }
    }

    /// 关闭评审 / 无响应：保持 plan 模式，结束回合等待用户。
    pub fn dismissed() -> Self {
        Self { verdict: PlanVerdict::Dismissed, mode: None, feedback: None }
    }
}

/// 计划审批回调。
#[async_trait]
pub trait PlanApprover: Send + Sync {
    async fn approve(&self, plan: &str) -> PlanDecision;
}

/// 会话上下文端口。
///
/// 控制类工具分支（`ProposePlan` 等）经此读取当前会话的运行时状态，
/// 模式门禁与计划文件回退由实现方（会话层）提供——loop 不持有任何
/// plan 专属字段，新增会话级能力时扩展本 trait 而非加参数。
pub trait SessionContext: Send + Sync {
    /// 当前会话是否处于 plan 模式。
    fn is_plan_mode(&self) -> bool;

    /// 读取当前会话计划文件内容。
    /// `None` = 无计划文件概念或文件不存在/不可读。
    fn plan_file_content(&self) -> Option<String>;

    /// 当前会话计划文件的工作区相对路径，
    /// 供审批结果回传给模型（实现阶段可回读）。
    /// `None` = 无计划文件概念（结果不含 `plan_file` 字段）。
    fn plan_file_path(&self) -> Option<String>;

    /// 模型经 `enter_plan_mode` 主动进入 plan 模式。实现方负责切换会话权限模式，
    /// 使权限门控与系统提示注入立即生效。
    fn enter_plan_mode(&self);
}

/// 目录授权回调。
#[async_trait]
pub trait DirectoryRequester: Send + Sync {
    async fn request(&self, reason: &str, path: &str, writable: bool) -> bool;
}

/// 工具结果类别（执行侧已知 `is_error` / 中断，观察者无需重判）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolOutcomeKind {
    Success,
    Failure,
    Interrupted,
}

/// 会话观察端口 — skill-learning 采集埋点（在工具结果记录单点即具备
/// 完整信息，单通道覆盖）。
///
/// 契约：实现方必须自保证方法轻量不阻塞主循环（缓冲后异步落盘）且错误不外溢；
/// `None` 注入时埋点零开销（一次分支判断）。子代理默认不注入。
pub trait SessionObserver: Send + Sync {
    fn on_user_message(&self, session_id: &str, turn: u64, text: &str);
    fn on_assistant_message(&self, session_id: &str, turn: u64, text: &str);
    fn on_tool_start(&self, session_id: &str, turn: u64, tool: &str, input: &Value);
    fn on_tool_result(
        &self,
        session_id: &str,
        turn: u64,
        tool: &str,
        output: &str,
        outcome: ToolOutcomeKind,
    );
    /// 回合结束：实现方由此异步触发 分析 → instinct → skill 生成 调度。
    fn on_turn_end(&self, session_id: &str, turn: u64);
}

#[cfg(test)]
#[path = "ports_tests.rs"]
mod tests;
