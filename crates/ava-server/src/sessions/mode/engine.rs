//! 会话感知决策层 [`SessionPermissionEngine`]：规则预检 + 按审批档位分发。

use std::sync::Arc;

use serde_json::Value;

use ava_harness::tools::permission::{Decision, PermissionEngine};
use ava_harness::tools::{RiskClass, ToolMetadata};

use super::plan::SESSION_READONLY_TOOLS;
use super::state::SessionModeState;
use super::types::{ApprovalTier, WorkflowState};

/// 会话感知决策层：规则预检 + 按审批档位分发。
///
/// 使需审批工具在此返回 `allowed:false + needs_user:true`，真正触发引擎
/// `approver.approve()`（修复原 `AllowAllPermissionEngine` 恒放行缺陷）。
#[derive(Clone)]
pub struct SessionPermissionEngine {
    /// 会话权限状态（含规则集）。
    pub state: Arc<SessionModeState>,
}

impl SessionPermissionEngine {
    /// 手动审批（对齐 codex `OnRequest`）：非只读工具需审批。
    fn evaluate_manual(&self, meta: &ToolMetadata) -> Decision {
        if meta.risk_class() == RiskClass::Read {
            Decision {
                allowed: true,
                needs_user: false,
                reason: "read-only".into(),
            }
        } else {
            Decision {
                allowed: false,
                needs_user: true,
                reason: "manual approval required".into(),
            }
        }
    }

    /// 自动审批（对齐 codex `Granular` 全开）：仅拦截 Critical（Exec/External）。
    fn evaluate_auto(&self, meta: &ToolMetadata) -> Decision {
        match meta.risk_class() {
            RiskClass::Exec | RiskClass::External => Decision {
                allowed: false,
                needs_user: true,
                reason: "critical approval required".into(),
            },
            _ => Decision {
                allowed: true,
                needs_user: false,
                reason: "auto approved".into(),
            },
        }
    }

    /// 完全放行（对齐 codex `Never`）：全部放行。
    fn evaluate_full(&self) -> Decision {
        Decision {
            allowed: true,
            needs_user: false,
            reason: "full access".into(),
        }
    }

    /// 计划模式（对齐 read-only 预设）：只读白名单 + shell 只读命令校验 +
    /// 计划文件唯一写例外。硬门禁：不可被规则/档位放宽。
    fn evaluate_plan(&self, tool: &str, arguments: &Value) -> Decision {
        if SESSION_READONLY_TOOLS.contains(&tool) {
            return Decision {
                allowed: true,
                needs_user: false,
                reason: "plan: allowed".into(),
            };
        }
        // 仅当前会话计划文件可写（对齐 claude-code `isSessionPlanFile` 特判），
        // 其余写路径一律拒绝。
        if matches!(tool, "WriteFile" | "EditFile") {
            return match arguments
                .get("path")
                .and_then(Value::as_str)
                .and_then(normalized_rel_path)
            {
                Some(p) if Some(p.as_str()) == self.state.plan_file_rel().as_deref() => Decision {
                    allowed: true,
                    needs_user: false,
                    reason: "plan: plan file".into(),
                },
                Some(_) => Decision {
                    allowed: false,
                    needs_user: false,
                    reason: "plan mode: only the plan file (.ava/plans/) may be edited".into(),
                },
                None => Decision {
                    allowed: false,
                    needs_user: false,
                    reason: "plan mode: read-only".into(),
                },
            };
        }
        // shell 经命令级只读校验放行（对齐 claude-code `validateFlags` 白名单 +
        // codex plan 模板「允许非变更操作」，失败关闭），其余一律拒绝。
        // 工具名按平台匹配（Windows `PowerShell` / Unix `Bash`）。
        if crate::shell_readonly::is_shell_tool(tool) {
            let readonly = arguments
                .get("command")
                .and_then(Value::as_str)
                .is_some_and(crate::shell_readonly::is_readonly_command);
            return if readonly {
                Decision {
                    allowed: true,
                    needs_user: false,
                    reason: "plan: read-only shell".into(),
                }
            } else {
                Decision {
                    allowed: false,
                    needs_user: false,
                    reason: "plan mode: shell command is not read-only".into(),
                }
            };
        }
        Decision {
            allowed: false,
            needs_user: false,
            reason: "plan mode: read-only".into(),
        }
    }

    /// 自定义（按规则，对齐 codex `Granular` 细粒度）：查风险等级覆盖，未命中
    /// 回退 manual。allow/deny 规则已在 [`Self::evaluate`] 预检统一处理。
    fn evaluate_custom(&self, meta: &ToolMetadata) -> Decision {
        let rules = self.state.rules();
        if let Some(needs) = rules.risk_overrides.get(&meta.risk_level) {
            return Decision {
                allowed: !needs,
                needs_user: *needs,
                reason: if *needs {
                    "custom: approval".into()
                } else {
                    "custom: approved".into()
                },
            };
        }
        self.evaluate_manual(meta)
    }
}

impl PermissionEngine for SessionPermissionEngine {
    fn evaluate(&self, tool_name: &str, arguments: &Value, metadata: &ToolMetadata) -> Decision {
        // 1. Plan 硬门禁：只读白名单 + 计划文件例外 + shell 只读校验，
        //    不可被规则/档位放宽。
        if self.state.workflow() == WorkflowState::Plan {
            return self.evaluate_plan(tool_name, arguments);
        }
        // 2/3. 规则预检：deny 优先于 allow（后者含「始终允许该工具/命令」
        //      落盘条目，跨会话生效），且优先于包括 Full 在内的一切档位。
        let rules = self.state.rules();
        if rules.deny_hit(tool_name, arguments) {
            return Decision {
                allowed: false,
                needs_user: false,
                reason: "custom: denied".into(),
            };
        }
        if rules.allow_hit(tool_name, arguments) {
            return Decision {
                allowed: true,
                needs_user: false,
                reason: "session grant".into(),
            };
        }
        // 4. shell 命令级只读特判（rg 检索、git log 等）：对齐 claude-code
        //    只读命令免审批，各档位直接放行；判定失败关闭，非白名单命令
        //    维持各档位原审批策略（plan 在 evaluate_plan 内特判）。
        if crate::shell_readonly::is_shell_tool(tool_name)
            && arguments
                .get("command")
                .and_then(Value::as_str)
                .is_some_and(crate::shell_readonly::is_readonly_command)
        {
            return Decision {
                allowed: true,
                needs_user: false,
                reason: "readonly shell command".into(),
            };
        }
        // 5. 档位分发。
        match self.state.tier() {
            ApprovalTier::Full => self.evaluate_full(),
            ApprovalTier::Auto => self.evaluate_auto(metadata),
            ApprovalTier::Custom => self.evaluate_custom(metadata),
            ApprovalTier::Manual => self.evaluate_manual(metadata),
        }
    }
}

/// 规范化工作区相对路径用于白名单比较：`\`→`/`、剥离 `./` 前缀、统一小写
/// （Windows 大小写不敏感 FS 一致语义）；含 `..`（逃逸尝试）返回 `None`
/// 失败关闭（工具层 `workspace.resolve` 二次兜底）。
fn normalized_rel_path(path: &str) -> Option<String> {
    if path.contains("..") {
        return None;
    }
    let mut normalized = path.replace('\\', "/");
    while let Some(stripped) = normalized.strip_prefix("./") {
        normalized = stripped.to_string();
    }
    Some(normalized.to_lowercase())
}
