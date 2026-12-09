//! slug 校验与拍平 — 安全关键。
//!
//! slug 会拼进 `<repo-root>/.claude/worktrees/<slug>` 与 git 分支名
//! `worktree/<slug>`。恶意 slug 可能造成目录穿越或 git ref D/F 冲突，故此处
//! 做白名单校验，并把 `/` 拍平为 `+`。

/// 每个 `/` 分隔段允许的字符：字母、数字、`.`、`_`、`-`。
fn valid_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && seg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
}

/// 校验并拍平 slug。
///
/// 规则：
/// - 总长 ≤ 64。
/// - 每个 `/` 分隔段非空，且只含 `[a-zA-Z0-9._-]`。
/// - 拒绝 `.` / `..` 段（路径穿越）。
/// - `/` 拍平为 `+`（git ref 中 `/` 会引发 D/F 冲突，且破坏 worktree remove）。
///
/// 返回拍平后的 slug（不含 `/`），可直接用于目录名与分支名。
pub fn validate_slug(input: &str) -> Result<String, crate::WorktreeError> {
    if input.is_empty() {
        return Err(crate::WorktreeError::InvalidSlug("empty slug".into()));
    }
    if input.len() > 64 {
        return Err(crate::WorktreeError::InvalidSlug(format!(
            "too long ({} > 64)",
            input.len()
        )));
    }
    for seg in input.split('/') {
        if !valid_segment(seg) {
            return Err(crate::WorktreeError::InvalidSlug(format!(
                "invalid segment `{seg}`"
            )));
        }
    }
    Ok(input.replace('/', "+"))
}

#[cfg(test)]
#[path = "slug_tests.rs"]
mod tests;
