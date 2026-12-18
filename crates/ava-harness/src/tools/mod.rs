//! `tools` — 工具抽象 + 注册表 + 权限放行类型（收敛自 ava-tools）。
//!
//! 自持其领域类型（模块自足原则），不依赖会话模型。权限作为工具放行的一部分
//! 归属本模块（`Decision` / `PermissionEngine` / `ApprovalOutcome` / `Approver`）。

pub mod core_tools;
pub mod image_budget;
pub mod permission;
pub mod ports;
pub mod prompt_vars;
pub mod registry;
pub mod reminder;
pub mod rules;
pub mod system_prompt;
pub mod tool;

pub use core_tools::{core_tool_names, is_core_tool};

pub use image_budget::{
    budget_blocks, budget_blocks_async, budget_data_url_checked, budget_media_urls_async,
    budget_messages, budget_messages_async, enforce_request_body_budget, evict_old_images,
    resolve_file_image_refs, resolve_file_image_refs_async, strip_all_media, IMAGE_TOKEN_ESTIMATE,
    MAX_CONTEXT_IMAGES, MAX_FILE_BYTES, MAX_IMAGE_BYTES, MAX_IMAGE_PIXELS, MAX_REQUEST_BODY_BYTES,
};
pub use permission::{
    ApprovalOutcome, ApprovalSubject, Approver, Decision, PermissionEngine, PermissionRequest,
};
pub use ports::{
    DirectoryRequester, PlanApprover, PlanDecision, PlanMode, QuestionAsker, SessionContext,
    SessionObserver, ToolOutcomeKind,
};
pub use registry::{FilteredRegistry, ToolRegistry, ToolSearchInfo};
pub use reminder::{
    escape_reminder_body, parse_slot_reminder, render_baseline_body, wrap_slot_reminder,
    wrap_system_reminder, ReminderPhase,
};
pub use prompt_vars::{Vars, interpolate};
pub use rules::{PermissionRule, RuleBehavior, RuleEngine, RuleMatch};
pub use system_prompt::{
    default_system_prompt, environment_section, environment_section_with, environment_vars,
    is_git_repo, minimal_environment_section, using_tools_section, SystemPromptBuilder,
    SystemPromptSection,
};
pub use tool::{RiskClass, ToolMetadata};
