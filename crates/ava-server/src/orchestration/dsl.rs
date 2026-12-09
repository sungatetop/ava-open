//! 编排 DSL 导入导出（对齐 Dify App DSL：单文件迁移与分享）。
//!
//! 格式（YAML，`serde_yaml` 序列化，图为 [`OrchestrationGraph`] 原样嵌入）：
//!
//! ```yaml
//! version: "1.0"          # DSL 格式版本（导入时过新即拒绝，对齐 Dify check_version_compatibility）
//! kind: ava-orchestration # 域标记（对齐 Dify kind: app）
//! app:
//!   name: xxx             # 编排名
//!   description: xxx      # 用途描述（可选）
//! graph:                  # 图定义（nodes/edges/environment_variables 原样）
//!   version: 1
//!   nodes: []
//!   edges: []
//!   environment_variables: []
//! ```
//!
//! 导出为**定义态**：仅 name/description/graph；会话运行态（status/usage/
//! conversation_variables/publish）不导出——conversation_variables 是运行时
//! 状态而非变量定义（ava 无独立的 conversation 变量声明模型），导入方从
//! 空白运行态起步。

use serde::{Deserialize, Serialize};

use super::model::OrchestrationSession;

/// 当前 DSL 格式版本。
pub const DSL_VERSION: &str = "1.0";
/// DSL 域标记（非此标记的文件拒绝导入）。
pub const DSL_KIND: &str = "ava-orchestration";

/// 编排 DSL 文档（导入导出的根结构）。
#[derive(Debug, Serialize, Deserialize)]
pub struct DslDocument {
    /// DSL 格式版本。
    pub version: String,
    /// 域标记（恒为 [`DSL_KIND`]）。
    pub kind: String,
    /// 编排元信息。
    pub app: DslApp,
    /// 图定义（与会话 `graph` 同构）。
    pub graph: super::model::OrchestrationGraph,
}

/// DSL 编排元信息（对齐 Dify `app:` 段，仅保留 ava 有的字段）。
#[derive(Debug, Serialize, Deserialize)]
pub struct DslApp {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// 从会话导出 DSL 文档（定义态：名称/描述/图）。
pub fn export_document(session: &OrchestrationSession) -> DslDocument {
    DslDocument {
        version: DSL_VERSION.to_string(),
        kind: DSL_KIND.to_string(),
        app: DslApp {
            name: session.name.clone(),
            description: session.description.clone(),
        },
        graph: session.graph.clone(),
    }
}

/// 序列化为 YAML 文本。
pub fn to_yaml(doc: &DslDocument) -> Result<String, String> {
    serde_yaml::to_string(doc).map_err(|e| format!("DSL 序列化失败: {e}"))
}

/// 解析并校验 DSL 文本：kind 必须匹配、版本不得过新（主版本号大于当前即拒）。
pub fn parse_document(yaml: &str) -> Result<DslDocument, String> {
    let doc: DslDocument = serde_yaml::from_str(yaml).map_err(|e| format!("DSL 解析失败: {e}"))?;
    if doc.kind != DSL_KIND {
        return Err(format!("非 {DSL_KIND} 文件（kind: {}）", doc.kind));
    }
    let major = doc
        .version
        .split('.')
        .next()
        .unwrap_or("")
        .parse::<u32>()
        .map_err(|_| format!("DSL 版本号非法: {}", doc.version))?;
    let current_major: u32 = DSL_VERSION
        .split('.')
        .next()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    if major > current_major {
        return Err(format!(
            "DSL 版本过新（{} > 当前支持 {}），请升级客户端后重试",
            doc.version, DSL_VERSION
        ));
    }
    Ok(doc)
}

#[cfg(test)]
#[path = "dsl_tests.rs"]
mod tests;
