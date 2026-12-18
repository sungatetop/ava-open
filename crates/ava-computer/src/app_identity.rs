//! CUA 应用身份与每应用授权判定（跨平台纯逻辑，Windows/macOS 后端共用）。
//!
//! 授权身份键为**规范化 exe 路径**（见 [`normalize_app_key`]），而非 `app_id`
//! （exe 文件名）：不同目录下的同名 exe 会互相冒用授权。业务层（`ava-server`）
//! 持有落盘/会话存储并经 [`AppConsentGate`] 注入查询，`ava-computer` 侧只做判定。
//! 决策见 `docs/ava-computer/decisions/adr-003-per-app-consent.md`。

use std::sync::Arc;

/// 每应用授权判定结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppConsent {
    /// 无记录：按既有流程（工具级审批）处理。
    Unset,
    /// 已授权该应用。
    Allow,
    /// 已拒绝该应用：工具直接短路，不执行也不弹审批卡。
    Deny,
}

/// 应用授权查询：入参为 [`normalize_app_key`] 的结果。
///
/// 由业务层注入（读取用户分区的 consent 存储）；缺省（未注入）视为全部
/// [`AppConsent::Unset`]，即不改变既有行为。
pub type AppConsentGate = Arc<dyn Fn(&str) -> AppConsent + Send + Sync>;

/// 一个应用的授权身份（`app_id` 展示名 + 规范化 `app_key` + 原始 exe 路径）。
///
/// 供业务层在「总是允许此应用」时把记录写入 consent 存储（ADR-003 D8）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppIdentity {
    /// exe 文件名派生的展示标识（如 `notepad`）。
    pub app_id: String,
    /// 授权身份键（[`normalize_app_key`]；exe 取不到时为 [`UNKNOWN_APP_KEY`]）。
    pub app_key: String,
    /// 原始 exe 路径（exe 取不到时为空串）。
    pub exe_path: String,
}

/// exe 路径取不到时的兜底身份键。
///
/// 该键**永不写入**落盘存储（每次都要重新审批），避免一次误放行覆盖所有
/// 不可识别进程（如更高完整性级别进程，`OpenProcess` 失败）。
pub const UNKNOWN_APP_KEY: &str = "unknown";

/// 规范化 exe 路径为授权身份键：去首尾空白、`\` → `/`、全小写。
///
/// 例：`C:\Windows\System32\notepad.exe` → `c:/windows/system32/notepad.exe`。
pub fn normalize_app_key(exe_path: &str) -> String {
    exe_path
        .trim()
        .replace('\\', "/")
        .to_ascii_lowercase()
}

/// 授权被拒绝时返回的结构化错误文案（指引改走审批或设置页撤销）。
pub(crate) fn denied_message(app_key: &str) -> String {
    format!(
        "APP_CONSENT_DENIED: app '{app_key}' is blocked by the user's per-app consent. \
         Do not retry this app; ask the user to remove the block in Settings > Computer Use > \
         per-app permissions if it was added by mistake."
    )
}

#[cfg(test)]
#[path = "app_identity_tests.rs"]
mod tests;
