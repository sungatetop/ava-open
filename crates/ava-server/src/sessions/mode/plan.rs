//! plan 模式域：只读白名单 + 系统提示 + plan 提议审批装饰器。

use std::sync::Arc;

use ava_harness::tools::ports::{PlanApprover, PlanDecision, PlanMode, PlanVerdict};

use super::state::SessionModeState;
use super::types::{ApprovalTier, WorkflowState};

/// 主会话 plan 模式只读白名单（对齐 ava-cli `READONLY_TOOLS` + claude-code
/// plan 模式「`isReadOnly()` 工具自动放行」语义——WebSearch/WebFetch 等
/// 只读探索工具在 plan 模式可用）。
///
/// 比子智能体白名单（`read_only_tools()`）多出 todo / 工具检索 /
/// 子智能体委派与状态查询、web 检索、图片分析、目标读取与只读浏览器
/// 探索（导航/截图/快照/抓包）等主会话常用无副作用工具。仅收录会话域
/// 实际注册且无写副作用的工具。
pub const SESSION_READONLY_TOOLS: &[&str] = &[
    "ReadFile",
    "ListDir",
    "Grep",
    "Glob",
    "TodoWrite",
    "ToolSearch",
    "SpawnAgent",
    "TaskStatus",
    // 记忆与历史检索（纯读：read 原文读取 / recall 语义召回 / memory_search
    // 全文检索 / session_search 跨会话搜索 / session_read 命中上下文读取）。
    "ReadMemory",
    "RecallMemory",
    "memory_search",
    "session_search",
    "session_read",
    // 只读探索（web 检索 / 图片分析 / 目标快照）。
    "WebFetch",
    "WebSearch",
    "DuckDuckGoSearch",
    "BingSearch",
    "BraveSearch",
    "TavilySearch",
    "SearxngSearch",
    "AnalyzeImage",
    "GetGoal",
    // 只读浏览器探索（内置浏览器控制：导航/截图/快照/抓包仅读取网页内容，
    // 不修改本地系统状态；Exec/InsertText 等可操作外部页面状态的工具不纳入）。
    "BrowserControlStatus",
    "BrowserControlTabsList",
    "BrowserControlNavigate",
    "BrowserControlTabsCreate",
    "BrowserControlTabsActivate",
    "BrowserControlScreenshot",
    "BrowserControlAccessibility",
    "BrowserControlNetworkCapture",
];

/// plan 模式系统提示（对齐 codex `plan.md` 模板与 claude-code
/// `getPlanModeV2Instructions`）：只读硬约束 + 探索/设计工作流 + `ProposePlan`
/// 收尾规则。工具白名单只是兜底，Agent 的规划行为靠这段提示塑造。
const PLAN_MODE_PROMPT: &str = r#"Plan mode is active. The user indicated that they do not want you to execute yet — you MUST NOT make any edits, run any non-readonly tools (including changing configs or making commits), or otherwise make any changes to the system. This supersedes any other instructions you have received. If the user asks for execution while in plan mode, treat it as a request to plan the execution, not perform it.

## Workflow

1. Explore first, ask second — ground yourself in the environment with read-only tools (ReadFile / ListDir / Grep / Glob, or spawn read-only sub-agents for parallel exploration). Actively look for existing functions, utilities, and patterns to reuse. Resolve every question that can be answered by exploration before asking the user.
2. Ask only what cannot be discovered — use AskUserQuestion for preferences, tradeoffs, and high-impact ambiguities the code cannot answer. Batch related questions; offer meaningful options with a recommended default. Never ask what you can find out from the repo.
3. Design the implementation — settle the approach, key interfaces, data flow, and edge cases until the plan is decision complete: the implementer should not need to make any further decisions.

## Finalization

When the plan is decision complete, build it in your plan file — a clear title, a brief summary, key changes grouped by subsystem, a test plan, and explicit assumptions; keep it concise and mention specific files only when needed to prevent mistakes — then call the ProposePlan tool with the plan argument left empty to submit the file content (pass the plan text directly only if no plan file is available). Do NOT ask "should I proceed?" in text — ProposePlan is the only way to request approval. Your turn should only end with either AskUserQuestion (clarifications) or ProposePlan (plan ready for approval).

If the plan is rejected, stay in plan mode, revise it using the feedback, and call ProposePlan again. After approval the session exits plan mode and you implement the plan."#;

/// plan 模式分节文本（纯函数形态）：
/// 非 plan 模式返回 `None`，harness 装配路径（M10）直接消费。
pub fn plan_mode_text(state: &SessionModeState) -> Option<String> {
    if !state.is_plan() {
        return None;
    }
    let mut text = PLAN_MODE_PROMPT.to_string();
    // Plan File Info（对齐 claude-code `getPlanModeV2Instructions` 的
    // planFileInfo 注入）：计划以文件形式增量构建，plan 模式唯一可写例外。
    if let Some(rel) = state.plan_file_rel() {
        let exists = state.plan_file_abs().is_some_and(|p| p.exists());
        let mut info = format!(
            "\n\n## Plan File Info\nPlan file: {rel} (workspace-relative; exists: {exists})\n\
             You should build your plan incrementally by writing to or editing this file. \
             NOTE that this is the only file you are allowed to edit — other than this you \
             are only allowed to take READ-ONLY actions. When the plan is ready, call \
             ProposePlan with the plan argument left empty to submit the plan file content."
        );
        if exists {
            info.push_str(
                "\nA plan file already exists — read it first and continue editing it rather than starting over.",
            );
        }
        text.push_str(&info);
    }
    Some(text)
}

/// plan 提议审批装饰器：按审批决策显式迁移两轴状态。
///
/// 对齐 codex / claude-code 语义——plan 模式覆盖「探索 → 提交计划 → 审批」阶段：
/// - **批准**：工作流回落 `Normal`（原档位语义显式化——用户所选执行模式即审批
///   档位：Auto → [`ApprovalTier::Auto`] 全权，Interactive → [`ApprovalTier::Manual`]
///   逐次审批），无需装饰器偷换模式串；
/// - **拒绝 / 超时**：保持 plan 状态，Agent 按反馈修订计划后重新 `ProposePlan`
///   （修订期间维持只读约束）。
pub struct AutoExitPlanApprover {
    /// 业务层计划审批器（WS 弹窗 / ACP 委托）。
    pub inner: Arc<dyn PlanApprover>,
    /// 会话权限状态（与主引擎决策层 / 子智能体门禁共享同一实例）。
    pub state: Arc<SessionModeState>,
    /// 批准退出 plan 后的模式变更记录回调（快照调用时两轴 → notice 落盘 +
    /// 广播；`None` = 测试缺省不记录）。
    pub on_exit: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[async_trait::async_trait]
impl PlanApprover for AutoExitPlanApprover {
    async fn approve(&self, plan: &str) -> PlanDecision {
        let decision = self.inner.approve(plan).await;
        if decision.verdict == PlanVerdict::Approve {
            self.state.set_workflow(WorkflowState::Normal);
            self.state
                .set_tier(match decision.mode.unwrap_or(PlanMode::Interactive) {
                    PlanMode::Auto => ApprovalTier::Auto,
                    PlanMode::Interactive => ApprovalTier::Manual,
                });
            if let Some(on_exit) = &self.on_exit {
                on_exit();
            }
        }
        decision
    }
}
