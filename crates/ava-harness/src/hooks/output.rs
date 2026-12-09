//! 钩子输出协议 — JSON 输出与退出码的语义解释。
//!
//! 协议要点：
//! - stdout 以 `{` 开头才按 JSON 解析，否则视为纯文本（transcript 展示，不进模型上下文）。
//! - JSON 解析失败 → 校验错误降级为非阻塞错误。
//! - 退出码语义：`exit 2` → 阻断（stderr 反馈模型）；`exit 0` → 成功；其他非零 → 非阻塞错误。
//! - JSON 输出优先于退出码：解析成功后以 JSON 语义为准。
//! - JSON `decision: block` / `hookSpecificOutput.permissionDecision: deny` 均产生阻断。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::command::HookEvent;

/// JSON 顶层 `decision` 字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Approve,
    Block,
}

/// 权限决策（`permissionDecision`: "allow" | "deny" | "ask"）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PermissionDecision {
    Allow,
    Deny,
    Ask,
}

impl PermissionDecision {
    /// 聚合优先级（deny > ask > allow）。
    fn rank(self) -> u8 {
        match self {
            PermissionDecision::Deny => 3,
            PermissionDecision::Ask => 2,
            PermissionDecision::Allow => 1,
        }
    }
}

/// `hookSpecificOutput`（按 `hookEventName` 内部标签区分；未知事件名
/// 降级为非阻塞错误）。
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "hookEventName")]
pub enum HookSpecificOutput {
    PreToolUse {
        #[serde(default, rename = "permissionDecision")]
        permission_decision: Option<PermissionDecision>,
        #[serde(default, rename = "permissionDecisionReason")]
        permission_decision_reason: Option<String>,
        #[serde(default, rename = "updatedInput")]
        updated_input: Option<Value>,
        #[serde(default, rename = "additionalContext")]
        additional_context: Option<String>,
    },
    PostToolUse {
        #[serde(default, rename = "additionalContext")]
        additional_context: Option<String>,
    },
    UserPromptSubmit {
        #[serde(default, rename = "additionalContext")]
        additional_context: Option<String>,
    },
    SessionStart {
        #[serde(default, rename = "additionalContext")]
        additional_context: Option<String>,
        #[serde(default, rename = "initialUserMessage")]
        initial_user_message: Option<String>,
        #[serde(default, rename = "watchPaths")]
        watch_paths: Vec<String>,
    },
    /// 未知事件名（serde `other` 兜底）。
    #[serde(other)]
    Unknown,
}

impl HookSpecificOutput {
    fn event_name(&self) -> Option<&'static str> {
        match self {
            HookSpecificOutput::PreToolUse { .. } => Some("PreToolUse"),
            HookSpecificOutput::PostToolUse { .. } => Some("PostToolUse"),
            HookSpecificOutput::UserPromptSubmit { .. } => Some("UserPromptSubmit"),
            HookSpecificOutput::SessionStart { .. } => Some("SessionStart"),
            HookSpecificOutput::Unknown => None,
        }
    }
}

/// hook stdout 的 JSON 输出 schema。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookJsonOutput {
    #[serde(rename = "continue", default)]
    pub continue_: Option<bool>,
    #[serde(default)]
    pub stop_reason: Option<String>,
    #[serde(default)]
    pub suppress_output: Option<bool>,
    #[serde(default)]
    pub decision: Option<Decision>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub system_message: Option<String>,
    /// 顶层旧版权限决策字段（保留兼容旧版输出）。
    #[serde(default, rename = "permissionDecision")]
    pub permission_decision: Option<PermissionDecision>,
    #[serde(default, rename = "hookSpecificOutput")]
    pub hook_specific_output: Option<HookSpecificOutput>,
}

/// 语义结果类别（Cancelled 随 abort 接线后启用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Success,
    Blocking,
    NonBlockingError,
}

/// 单个钩子的执行与语义结果。
#[derive(Debug, Clone, Default)]
pub struct HookOutput {
    pub command: String,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
    /// 进程成功退出 / HTTP 2xx。
    pub success: bool,
    pub outcome: Option<Outcome>,
    /// 阻断反馈文案：exit 2 → stderr；JSON block/deny → reason。
    pub blocking_error: Option<String>,
    pub prevent_continuation: bool,
    pub stop_reason: Option<String>,
    pub system_message: Option<String>,
    pub permission: Option<PermissionDecision>,
    pub permission_decision_reason: Option<String>,
    pub additional_context: Option<String>,
    pub initial_user_message: Option<String>,
    pub watch_paths: Vec<String>,
    pub updated_input: Option<Value>,
    /// 非 JSON stdout（exit 0 时仅用于 transcript 展示，不进模型上下文）。
    pub plain_text: Option<String>,
    /// JSON 校验失败 / 事件名不匹配的错误详情。
    pub validation_error: Option<String>,
}

/// 传输形态（决定成功判定与 JSON 解析入口）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Transport {
    /// shell 命令（退出码语义）。
    Process,
    /// HTTP 钩子（2xx 语义，空响应体视为 `{}`）。
    Http,
}

/// 构造原始执行结果（语义字段待 `apply_semantics` 填充）。
pub(crate) fn raw_output(command: String, stdout: String, stderr: String, exit_code: Option<i32>, success: bool) -> HookOutput {
    HookOutput { command, stdout, stderr, exit_code, success, ..HookOutput::default() }
}

/// 应用输出协议语义（JSON 分支 + 退出码分支）。
pub(crate) fn apply_semantics(mut out: HookOutput, event: HookEvent, transport: Transport) -> HookOutput {
    let trimmed = out.stdout.trim().to_string();
    let json = if trimmed.starts_with('{') {
        match serde_json::from_str::<HookJsonOutput>(&trimmed) {
            Ok(json) => Some(json),
            Err(e) => {
                // 校验失败 → 非阻塞错误。
                out.validation_error = Some(format!("Hook JSON output validation failed: {e}"));
                out.success = false;
                out.outcome = Some(Outcome::NonBlockingError);
                return out;
            }
        }
    } else if transport == Transport::Http && out.success && trimmed.is_empty() {
        // HTTP 空响应体（2xx）视为空 JSON 对象。
        serde_json::from_str::<HookJsonOutput>("{}").ok()
    } else {
        None
    };

    if let Some(json) = json {
        // JSON 优先于退出码（退出码仅在无 JSON 时生效）。
        return apply_json_semantics(out, event, json);
    }

    match (transport, out.exit_code) {
        // exit 2 → 阻断，stderr 反馈模型。
        (Transport::Process, Some(2)) => {
            let stderr = out.stderr.trim();
            let stderr = if stderr.is_empty() { "No stderr output" } else { stderr };
            out.blocking_error = Some(format!("[{}]: {stderr}", out.command));
            out.outcome = Some(Outcome::Blocking);
            out
        }
        // 其他非零退出码 / spawn 失败 / 超时 → 非阻塞错误（不阻断）。
        (Transport::Process, code) if code != Some(0) => {
            out.outcome = Some(Outcome::NonBlockingError);
            out
        }
        // HTTP 非 2xx 纯文本 → 非阻塞错误。
        (Transport::Http, code) if code.is_none_or(|c| !(200..300).contains(&c)) => {
            out.outcome = Some(Outcome::NonBlockingError);
            out
        }
        // exit 0 / HTTP 2xx 纯文本 → 成功，stdout 仅用于 transcript 展示。
        (_, _) => {
            if !out.stdout.is_empty() {
                out.plain_text = Some(out.stdout.clone());
            }
            out.outcome = Some(Outcome::Success);
            out
        }
    }
}

/// JSON → 决策映射。
fn apply_json_semantics(mut out: HookOutput, event: HookEvent, json: HookJsonOutput) -> HookOutput {
    // hookSpecificOutput 事件名必须与触发事件一致，否则降级为非阻塞错误。
    if let Some(spec) = &json.hook_specific_output {
        match spec.event_name() {
            Some(name) if name == event.as_str() => {}
            _ => {
                out.validation_error = Some(format!(
                    "Hook returned incorrect event name: expected '{}' but got '{}'",
                    event.as_str(),
                    spec.event_name().unwrap_or("unknown")
                ));
                out.success = false;
                out.outcome = Some(Outcome::NonBlockingError);
                return out;
            }
        }
    }

    if json.continue_ == Some(false) {
        out.prevent_continuation = true;
        out.stop_reason = json.stop_reason.clone();
    }

    match json.decision {
        Some(Decision::Approve) => out.permission = Some(PermissionDecision::Allow),
        Some(Decision::Block) => {
            out.permission = Some(PermissionDecision::Deny);
            out.blocking_error =
                Some(json.reason.clone().unwrap_or_else(|| "Blocked by hook".to_string()));
        }
        None => {}
    }

    if let Some(permission_decision) = json.permission_decision {
        apply_permission_decision(&mut out, permission_decision, json.reason.as_deref(), None);
    }

    if let Some(system_message) = json.system_message {
        out.system_message = Some(system_message);
    }

    let has_hook_specific = json.hook_specific_output.is_some();
    match json.hook_specific_output {
        Some(HookSpecificOutput::PreToolUse { permission_decision, permission_decision_reason, updated_input, additional_context }) => {
            if let Some(pd) = permission_decision {
                apply_permission_decision(
                    &mut out,
                    pd,
                    json.reason.as_deref(),
                    permission_decision_reason.as_deref(),
                );
            }
            if let Some(reason) = permission_decision_reason {
                out.permission_decision_reason = Some(reason);
            }
            out.updated_input = updated_input;
            out.additional_context = additional_context;
        }
        Some(HookSpecificOutput::PostToolUse { additional_context })
        | Some(HookSpecificOutput::UserPromptSubmit { additional_context }) => {
            out.additional_context = additional_context;
        }
        Some(HookSpecificOutput::SessionStart { additional_context, initial_user_message, watch_paths }) => {
            out.additional_context = additional_context;
            out.initial_user_message = initial_user_message;
            out.watch_paths = watch_paths;
        }
        _ => {}
    }

    // UserPromptSubmit 的 additionalContext 为必填（schema 强校验）。
    if event == HookEvent::UserPromptSubmit
        && out.additional_context.is_none()
        && has_hook_specific
    {
        out.validation_error =
            Some("UserPromptSubmit hookSpecificOutput requires 'additionalContext'".to_string());
        out.success = false;
        out.outcome = Some(Outcome::NonBlockingError);
        return out;
    }

    // permission 与 reason 同时存在时补充决策理由。
    if out.permission.is_some() {
        if let Some(reason) = json.reason {
            out.permission_decision_reason.get_or_insert(reason);
        }
    }

    if !json.suppress_output.unwrap_or(false) && !out.stdout.trim().is_empty() {
        out.plain_text = Some(out.stdout.clone());
    }
    out.outcome = Some(if out.blocking_error.is_some() { Outcome::Blocking } else { Outcome::Success });
    out
}

/// 权限决策映射（deny 产生阻断，message 优先级：permissionDecisionReason > reason > 默认）。
fn apply_permission_decision(
    out: &mut HookOutput,
    decision: PermissionDecision,
    reason: Option<&str>,
    decision_reason: Option<&str>,
) {
    out.permission = Some(decision);
    if decision == PermissionDecision::Deny {
        let message = decision_reason
            .or(reason)
            .unwrap_or("Blocked by hook")
            .to_string();
        out.blocking_error = Some(message);
    }
}

/// 聚合钩子结果。
#[derive(Debug, Clone, Default)]
pub struct AggregatedHookResult {
    /// 每个钩子的执行与语义结果（按配置顺序）。
    pub outputs: Vec<HookOutput>,
    /// 阻断反馈文案列表（全部保留）。
    pub blocking_errors: Vec<String>,
    /// 注入模型上下文的补充片段（保序合并）。
    pub additional_contexts: Vec<String>,
    /// 聚合权限决策（deny > ask > allow）。
    pub permission: Option<PermissionDecision>,
    pub permission_decision_reason: Option<String>,
    /// 钩子改写后的工具入参（多钩子时后者覆盖）。
    pub updated_input: Option<Value>,
    pub prevent_continuation: bool,
    pub stop_reason: Option<String>,
    pub initial_user_message: Option<String>,
    pub watch_paths: Vec<String>,
}

impl AggregatedHookResult {
    /// 是否存在阻断（blocking_error 非空）。
    pub fn blocked(&self) -> bool {
        !self.blocking_errors.is_empty()
    }

    pub(crate) fn push(&mut self, out: HookOutput) {
        if let Some(err) = &out.blocking_error {
            self.blocking_errors.push(err.clone());
        }
        if let Some(ctx) = &out.additional_context {
            self.additional_contexts.push(ctx.clone());
        }
        if let Some(pd) = out.permission {
            let take = match self.permission {
                None => true,
                Some(cur) => pd.rank() > cur.rank(),
            };
            if take {
                self.permission = Some(pd);
                self.permission_decision_reason = out.permission_decision_reason.clone();
            }
        }
        if out.updated_input.is_some() {
            self.updated_input = out.updated_input.clone();
        }
        if out.prevent_continuation {
            self.prevent_continuation = true;
            if self.stop_reason.is_none() {
                self.stop_reason = out.stop_reason.clone();
            }
        }
        if out.initial_user_message.is_some() && self.initial_user_message.is_none() {
            self.initial_user_message = out.initial_user_message.clone();
        }
        self.watch_paths.extend(out.watch_paths.iter().cloned());
        self.outputs.push(out);
    }
}

#[cfg(test)]
#[path = "output_tests.rs"]
mod tests;
