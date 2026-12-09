//! 工作流导入：格式识别、API 格式校验、api_key 脱敏、落盘。
//!
//! 导入单通道：仅接受 ComfyUI 前端「导出 (API)」文件（设计文档 §4.2）；
//! UI→API 自动转换由 [`crate::uiconv`] 提供（经 golden 差分测试对齐参考行为）；
//! [`UiToApiConverter`]
//! trait 保留为扩展点，供未来替换/包装转换实现。

use serde_json::Value;
use std::path::{Path, PathBuf};

use crate::error::ComfyError;
use crate::graph;

/// 工作流格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkflowFormat {
    /// API 格式（node_id 寻址，可执行）。
    Api,
    /// UI 格式（nodes/links 画布格式，不可直接执行）。
    Ui,
}

/// 识别工作流格式：顶层含 `nodes` + `links` 数组即 UI 格式。
pub fn detect_format(value: &Value) -> WorkflowFormat {
    let has_nodes = value.get("nodes").and_then(Value::as_array).is_some();
    let has_links = value.get("links").and_then(Value::as_array).is_some();
    if has_nodes && has_links {
        WorkflowFormat::Ui
    } else {
        WorkflowFormat::Api
    }
}

/// UI→API 工作流转换器扩展点（预留）。
///
/// Python 参考实现约 2.4k–3k LoC（含子图展开与 widget 对齐）；移植评估见
/// `docs/ava-server/modules/comfy/comfyui-graph-to-prompt-rust-port-assessment.md`。
/// 当前导入通道仅接受 API 格式；后续实现方在导入前调用本 trait 先行转换。
pub trait UiToApiConverter: Send + Sync {
    /// 将 UI 格式工作流转换为可执行的 API 格式 graph。
    ///
    /// 转换失败（子图/动态组合不支持等）应返回 [`ComfyError::InvalidWorkflow`]。
    fn convert(&self, ui_workflow: &Value) -> Result<Value, ComfyError>;
}

/// 导入报告。
#[derive(Debug, Clone)]
pub struct ImportReport {
    /// 非阻断警告（如明文 api_key 已置空）。
    pub warnings: Vec<String>,
    /// 落盘路径。
    pub path: PathBuf,
}

/// 校验并规范模型/工作流名（禁止路径分隔符与 `..`，去除 `.json` 后缀）。
pub fn sanitize_model_name(name: &str) -> Result<String, ComfyError> {
    let trimmed = name.trim().trim_end_matches(".json");
    if trimmed.is_empty() {
        return Err(ComfyError::InvalidWorkflow("工作流名为空".into()));
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains("..") {
        return Err(ComfyError::InvalidWorkflow(format!(
            "工作流名禁止包含路径分隔符或 `..`: {trimmed}"
        )));
    }
    Ok(trimmed.to_string())
}

/// 导入一个 API 格式工作流到本地目录（校验 + 脱敏 + 落盘；重复导入按名覆盖）。
pub fn import_workflow(
    workflows_dir: &Path,
    name: &str,
    content: &Value,
) -> Result<ImportReport, ComfyError> {
    let name = sanitize_model_name(name)?;
    if detect_format(content) == WorkflowFormat::Ui {
        return Err(ComfyError::InvalidWorkflow(
            "这是 UI 格式工作流，无法直接执行；请在 ComfyUI 前端菜单选择「导出 (API)」后重试"
                .into(),
        ));
    }
    graph::validate_api_graph(content)?;
    let (sanitized, warnings) = sanitize_secrets(content);
    std::fs::create_dir_all(workflows_dir)?;
    let path = workflows_dir.join(format!("{name}.json"));
    let pretty = serde_json::to_string_pretty(&sanitized)?;
    std::fs::write(&path, pretty)?;
    Ok(ImportReport { warnings, path })
}

/// api_key 脱敏扫描：inputs 中键名含 `api_key` 的非空字符串置空并告警（非阻断）。
fn sanitize_secrets(content: &Value) -> (Value, Vec<String>) {
    let mut value = content.clone();
    let mut warnings = Vec::new();
    let Some(nodes) = value.as_object_mut() else {
        return (value, warnings);
    };
    for (node_id, node) in nodes {
        let Some(inputs) = node.get_mut("inputs").and_then(Value::as_object_mut) else {
            continue;
        };
        for (field, field_value) in inputs {
            let is_key_field = field.to_lowercase().contains("api_key");
            let is_nonempty_str = field_value.as_str().is_some_and(|s| !s.is_empty());
            if is_key_field && is_nonempty_str {
                *field_value = Value::String(String::new());
                warnings.push(format!(
                    "节点 {node_id}.{field} 含明文 api_key，已置空（请经 secrets 注入）"
                ));
            }
        }
    }
    (value, warnings)
}

#[cfg(test)]
#[path = "convert_tests.rs"]
mod tests;
