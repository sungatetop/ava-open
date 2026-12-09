//! HTTP 辅助工具（鉴权头解析、环境开关）。

use axum::http::HeaderMap;

/// 从 `authorization: Bearer <token>` 头解析 token。
pub fn bearer_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(std::string::ToString::to_string)
}

/// worktree mode 开关：`AVA_WORKTREE_MODE` 环境变量控制是否启用 worktree 工具。
///
/// 默认启用；设为 `false` / `0` / `off` / `no`（不区分大小写）时禁用，
/// worktree 工具（EnterWorktree / ExitWorktree）不注册，`ToolSearch` 也搜不到。
pub fn worktree_mode_enabled() -> bool {
    match std::env::var("AVA_WORKTREE_MODE") {
        Ok(v) => !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "false" | "0" | "off" | "no" | "n"
        ),
        Err(_) => true,
    }
}
