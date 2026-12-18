//! 权限两轴词汇：审批档位 [`ApprovalTier`] + 工作流状态 [`WorkflowState`]。

/// 审批档位（会话单选四档；plan 不在其中——那是工作流状态轴）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalTier {
    /// 手动审批（对齐 codex `OnRequest`）：非只读工具逐次弹窗确认。
    Manual,
    /// 自动审批（对齐 `Granular`，默认档）：普通类放行，仅拦截 Critical
    /// （Exec/External）。
    #[default]
    Auto,
    /// 完全放行（对齐 `Never`）：全部放行不弹窗（deny 规则仍优先拦截）。
    Full,
    /// 自定义规则：查 `SessionRuleSet`，未命中回退 Manual 语义。
    Custom,
}

impl ApprovalTier {
    /// 档位的 API 字符串形态（snake_case，与 serde 序列化一致）。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Auto => "auto",
            Self::Full => "full",
            Self::Custom => "custom",
        }
    }

    /// 从 API 字符串解析档位（`plan` 属工作流轴而非档位，返回 `None`）。
    pub fn from_tier_str(tier: &str) -> Option<Self> {
        match tier {
            "manual" => Some(Self::Manual),
            "auto" => Some(Self::Auto),
            "full" => Some(Self::Full),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

/// 工作流状态（与审批档位正交的轴）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowState {
    /// 常规执行。
    #[default]
    Normal,
    /// 计划模式：只读白名单 + 计划文件唯一写例外，由 `/plan` 指令或
    /// `enter_plan_mode` 进入，审批退出后回落原档位。
    Plan,
}

impl WorkflowState {
    /// 状态的 API 字符串形态（snake_case，与 serde 序列化一致）。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Plan => "plan",
        }
    }
}

/// 会话级能力（「本会话内不再重复询问」的授权单元）。
///
/// 只存内存（[`super::SessionModeState`]），**不落盘**——进程重启 / 新会话重新
/// 询问一次。应用级托管不在此列（走每应用授权存储），见 ADR-018 D5/D6。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Capability {
    /// 系统级键鼠接管（全局快捷键 / 无归属应用坐标操作）；`system_input_enabled`
    /// 仍是硬门禁，本能力只免除逐次询问。
    SystemInput,
    /// 目标应用不可识别（高权限进程等）的电脑操作。
    UnknownAppTarget,
}

impl Capability {
    /// API 字符串形态（前端 `session_capability` 回填用）。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::SystemInput => "system_input",
            Self::UnknownAppTarget => "unknown_app",
        }
    }

    /// 从 API 字符串解析（未知值 `None` → 路由层 400）。
    pub fn from_capability_str(raw: &str) -> Option<Self> {
        match raw {
            "system_input" => Some(Self::SystemInput),
            "unknown_app" => Some(Self::UnknownAppTarget),
            _ => None,
        }
    }
}
