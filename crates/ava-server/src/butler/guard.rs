//! `guard` — butler 代批高危硬护栏（设计 §5.6 / D6 硬约束层）。
//!
//! deny-by-default 清单在工具分类层强制：`resolve_approval(approve)` 回填前
//! 先对待审批项（工具名 + shell 命令）分类，命中禁用清单一律拒绝代批——
//! 安全纪律提示词（软约束）判断错误也无法越过本护栏。
//!
//! 清单语义**只收紧不放宽**：`<AVA_HOME>/butler/guard.json` 可追加禁用工具 /
//! 命令片段（缺省文件缺失 = 纯默认清单），不提供任何放宽通道（deny-by-default
//! 的不变量：默认即最宽允许面）。

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::BUTLER_DIR;

/// 硬护栏覆盖文件名（`<AVA_HOME>/butler/guard.json`）。
pub(crate) const GUARD_FILE: &str = "guard.json";

/// 硬护栏配置：默认清单 + guard.json 追加项（只收紧）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GuardConfig {
    /// 追加禁用工具名（精确匹配，忽略大小写）。
    pub deny_tools: Vec<String>,
    /// 追加禁用命令片段（子串匹配，忽略大小写）。
    pub deny_command_patterns: Vec<String>,
}

/// 硬护栏命中：携带命中的规则（代批失败提示与留痕用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardHit {
    /// 命中规则的可读描述（如 `command contains "git push"`）。
    pub rule: String,
}

impl GuardConfig {
    /// 默认 deny 清单（§5.6：发布 / 推送 / 批量删除 / 系统与权限变更）。
    ///
    /// 设计取舍：清单是子串匹配（误伤可接受——宁可升级不可代批高危），覆盖
    /// 五类高危面：发布推送 / 批量删除 / 磁盘格式化 / 提权与权限变更 / 计划
    /// 任务与注册表。
    pub fn defaults() -> Self {
        Self {
            deny_tools: Vec::new(),
            deny_command_patterns: [
                // 发布 / 推送（不可逆外发）。
                "git push",
                "npm publish",
                "pnpm publish",
                "yarn publish",
                "cargo publish",
                "twine upload",
                "docker push",
                "helm push",
                "gh release",
                "gh pr merge",
                // 批量删除 / 格式化（不可逆破坏）。
                "rm -rf",
                "remove-item -recurse",
                "remove-item -r ",
                "del /s",
                "rmdir /s",
                "rd /s",
                "format ",
                "mkfs",
                "diskpart",
                // 提权 / 权限与系统配置变更。
                "sudo ",
                "chmod ",
                "chown ",
                "icacls",
                "cacls ",
                "schtasks",
                "reg add",
                "reg delete",
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
        }
    }

    /// 合并覆盖文件（**只追加**）：guard.json 的条目追加到默认清单之后。
    fn merged(mut self, extra: GuardConfig) -> Self {
        self.deny_tools.extend(extra.deny_tools);
        self.deny_command_patterns
            .extend(extra.deny_command_patterns);
        self
    }
}

/// 加载生效清单：默认清单 + `<AVA_HOME>/butler/guard.json` 追加项。
/// 文件缺失 → 纯默认；解析失败 → 告警回退默认（fail-closed）。
pub(crate) fn load_config(data_dir: &Path) -> GuardConfig {
    let defaults = GuardConfig::defaults();
    let path = data_dir.join(BUTLER_DIR).join(GUARD_FILE);
    let Ok(raw) = fs::read_to_string(&path) else {
        return defaults;
    };
    match serde_json::from_str::<GuardConfig>(&raw) {
        Ok(extra) => defaults.merged(extra),
        Err(e) => {
            tracing::warn!(
                path = %path.display(),
                error = %e,
                "guard.json 解析失败，回退默认硬护栏清单（fail-closed）"
            );
            defaults
        }
    }
}

/// 分类待审批项：命中 deny 清单返回 [`GuardHit`]（`None` = 不在禁用面，是否
/// 允许由提示词软约束裁决）。
pub(crate) fn classify(
    tool_name: &str,
    command: Option<&str>,
    config: &GuardConfig,
) -> Option<GuardHit> {
    let tool_lower = tool_name.to_lowercase();
    if config
        .deny_tools
        .iter()
        .any(|t| t.to_lowercase() == tool_lower)
    {
        return Some(GuardHit {
            rule: format!("tool \"{tool_name}\" 在禁用工具清单"),
        });
    }
    let command = command?;
    let command_lower = command.to_lowercase();
    config
        .deny_command_patterns
        .iter()
        .find(|pattern| command_lower.contains(pattern.as_str()))
        .map(|pattern| GuardHit {
            rule: format!("命令命中禁用片段 \"{pattern}\""),
        })
}

#[cfg(test)]
#[path = "guard_tests.rs"]
mod tests;
