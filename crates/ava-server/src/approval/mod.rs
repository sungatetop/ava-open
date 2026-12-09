//! 审批相关（M4 增强 + C2 会话级常驻授权）。

pub mod directory_requester;
pub mod grants;
pub mod plan_approver;
pub mod question_asker;
pub mod reviewer;
pub mod session_scoped;
pub mod task_auto_approver;
pub mod ws_approver;

pub use directory_requester::WsDirectoryRequester;
pub use grants::SessionGrants;
pub use plan_approver::WsPlanApprover;
pub use question_asker::WsQuestionAsker;
pub use reviewer::{
    AutoReview, AutoReviewer, IntentLimits, IntentSnapshot, IntentSource, LlmAutoReviewer,
    ReviewDecision, ReviewInput, ReviewRecord, ReviewerConfig,
};
pub use session_scoped::{
    scoped_interactive_key, SessionScopedDirectoryRequester, SessionScopedPlanApprover,
};
pub use task_auto_approver::TaskAutoPlanApprover;
pub use ws_approver::WsApprover;
