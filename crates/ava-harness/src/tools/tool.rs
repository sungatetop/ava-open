//! 工具元数据：风险分类与审批/并行门控的单一事实来源。

/// 工具风险分类 — 权限/并行/审批门控的**单一事实来源**。
///
/// `risk_level` 字符串（`"low"` / `"write"` / `"medium"` / `"high"`）作为序列化表示保留，
/// 经 [`RiskClass::from_level`] 归一化为本枚举；决策逻辑一律读取本枚举而非原始字符串。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskClass {
    /// 只读/搜索：可并发、默认无需审批。
    Read,
    /// 本地写入：需审批、串行。
    WriteLocal,
    /// 命令执行：需审批、串行。
    Exec,
    /// 外部/网络：需审批、串行。
    External,
}

impl RiskClass {
    /// 从 `risk_level` 字符串归一化。未知值保守回退为 `Read`（只读最安全）。
    pub fn from_level(level: &str) -> Self {
        match level {
            "low" | "read" | "readonly" => RiskClass::Read,
            "write" | "writelocal" => RiskClass::WriteLocal,
            "medium" | "exec" | "shell" => RiskClass::Exec,
            "high" | "external" | "network" => RiskClass::External,
            _ => RiskClass::Read,
        }
    }

    /// 序列化为 `risk_level` 字符串（与既有构造兼容）。
    pub fn as_str(self) -> &'static str {
        match self {
            RiskClass::Read => "low",
            RiskClass::WriteLocal => "write",
            RiskClass::Exec => "medium",
            RiskClass::External => "high",
        }
    }

    /// 是否可并行执行（仅只读可并发）。
    pub fn parallel_safe(self) -> bool {
        matches!(self, RiskClass::Read)
    }

    /// 是否需审批（仅只读默认免审批）。
    pub fn requires_approval(self) -> bool {
        !matches!(self, RiskClass::Read)
    }
}

/// 工具元数据（用于权限/并行判定/按需装配）。
#[derive(Debug, Clone, Default)]
pub struct ToolMetadata {
    /// 风险等级字符串（序列化表示）："low" / "write" / "medium" / "high"。
    /// 决策逻辑应经 [`RiskClass::from_level`] 读取，而非直接比较字符串。
    pub risk_level: String,
    /// 是否需要审批。
    pub requires_approval: bool,
    /// 工具分类（供 tool/search 分类查询）：如 "file" / "search" / "shell" / "mcp"。
    pub category: String,
}

impl ToolMetadata {
    /// 便捷构造：低风险、默认加载。
    pub fn low(category: impl Into<String>) -> Self {
        Self {
            risk_level: "low".into(),
            requires_approval: false,
            category: category.into(),
        }
    }

    /// 便捷构造：写入风险、需审批、默认加载。
    pub fn write(category: impl Into<String>) -> Self {
        Self {
            risk_level: "write".into(),
            requires_approval: true,
            category: category.into(),
        }
    }

    /// 便捷构造：命令执行风险、需审批、默认加载。
    pub fn exec(category: impl Into<String>) -> Self {
        Self {
            risk_level: "medium".into(),
            requires_approval: true,
            category: category.into(),
        }
    }

    /// 便捷构造：外部/网络风险、需审批、默认加载。
    pub fn external(category: impl Into<String>) -> Self {
        Self {
            risk_level: "high".into(),
            requires_approval: true,
            category: category.into(),
        }
    }

    /// 归一化的风险分类（单一事实来源）。
    pub fn risk_class(&self) -> RiskClass {
        RiskClass::from_level(&self.risk_level)
    }

    /// 是否可并行执行（仅只读且免审批）。
    pub fn parallel_safe(&self) -> bool {
        self.risk_class().parallel_safe() && !self.requires_approval
    }
}

#[cfg(test)]
#[path = "tool_tests.rs"]
mod tests;
