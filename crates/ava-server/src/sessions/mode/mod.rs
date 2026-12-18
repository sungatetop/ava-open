//! 会话级权限档位状态与决策层（两轴模型）。
//!
//! 单一事实源：每个会话一个 [`SessionModeState`]，主引擎决策层
//! （[`SessionPermissionEngine`]）、子智能体 plan 门禁（`with_plan_gate` 闭包）
//! 与 HTTP 切换接口三方共享同一状态。
//!
//! 两轴解耦（对齐 codex `AskForApproval` 策略 + read-only 预设）：
//! - **审批档位 [`ApprovalTier`]**（单选四档）：`auto`（默认，对齐 `Granular`，
//!   仅拦截 Critical）、`manual`（对齐 `OnRequest`，非只读逐次弹窗）、`full`
//!   （对齐 `Never`，全部放行）、`custom`（按 `SessionRuleSet` 规则，未命中
//!   回退 manual 语义）；
//! - **工作流状态 [`WorkflowState`]**：`normal` / `plan`——plan 是覆盖态而非档位，
//!   由 `/plan` 指令或 `enter_plan_mode` 进入（只读硬门禁），审批退出后按
//!   审批时选择的执行模式重设档位（`Auto`/`Interactive` → 对应档位）。
//!
//! 决策顺序（[`SessionPermissionEngine::evaluate`]）：plan 硬门禁 → deny 规则
//! （优先于包括 Full 在内的一切档位）→ allow 规则（含命令前缀 / 路径 glob
//! 内容匹配）→ shell 只读特判（失败关闭）→ 档位分发。使需审批工具返回
//! `allowed:false + needs_user:true`，真正触发引擎 `approver.approve()`。
//!
//! 模块分层（对齐 onion `plan/` 五文件 + dsh package 模式）：
//! [`types`]（词汇）→ [`state`]（状态持有）→ [`plan`]（plan 域白名单 +
//! 提示词 + 审批装饰器）→ [`engine`]（决策层）→ [`tier_exec`]（沙箱映射
//! seam）→ [`registry`]（会话注册表）。

mod engine;
mod plan;
mod registry;
mod session_context;
mod state;
mod tier_exec;
mod types;

pub use engine::SessionPermissionEngine;
pub use plan::{plan_mode_text, AutoExitPlanApprover};
pub use registry::SessionModeRegistry;
pub use state::SessionModeState;
pub use tier_exec::TierExecModeSource;
pub use types::{ApprovalTier, Capability, WorkflowState};

#[cfg(test)]
#[path = "mode_tests.rs"]
mod tests;
