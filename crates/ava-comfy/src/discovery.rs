//! 实例侧工作流发现：V2 列表 + V1 降级；`%2F` 编码读取（aiohttp 单段路由契约）。
//!
//! 实测契约（ComfyUI 0.37.4）：
//! - V2 `GET /v2/userdata?path=workflows` → `[{path, size, type}]`（path 含 `workflows/` 前缀）
//! - V1 `GET /userdata?dir=workflows&recurse=true&full_info=true&split=true` → `[{path, size}]`
//!   （path 相对 dir，需补 `workflows/` 前缀）
//! - 读取 `GET /userdata/{file}`：路径中斜杠必须编码为 `%2F`（服务端自行 unquote），
//!   直接写 `workflows/x.json` 会 404

use serde_json::Value;

use crate::client::ComfyClient;
use crate::error::ComfyError;

/// 实例上的一个用户工作流文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceWorkflow {
    /// 相对 userdata 根的完整路径（如 `workflows/text2image.json`），读取用。
    pub path: String,
    /// 显示名（文件名）。
    pub name: String,
    /// 文件大小（字节）；实例未提供时为 [`None`]。
    pub size: Option<u64>,
}

impl ComfyClient {
    /// 列出实例用户目录下的工作流（`userdata/workflows`）。
    ///
    /// 优先 V2；请求失败（旧版本无该路由）自动降级 V1。
    pub async fn list_instance_workflows(&self) -> Result<Vec<InstanceWorkflow>, ComfyError> {
        match self
            .get_json("/v2/userdata", &[("path", "workflows")])
            .await
        {
            Ok(value) => Ok(value
                .as_array()
                .map(|items| items.iter().filter_map(instance_workflow_from_v2).collect())
                .unwrap_or_default()),
            Err(_) => {
                let value = self
                    .get_json(
                        "/userdata",
                        &[
                            ("dir", "workflows"),
                            ("recurse", "true"),
                            ("full_info", "true"),
                            ("split", "true"),
                        ],
                    )
                    .await?;
                Ok(value
                    .as_array()
                    .map(|items| items.iter().filter_map(instance_workflow_from_v1).collect())
                    .unwrap_or_default())
            }
        }
    }

    /// 读取实例上的一个工作流文件并解析为 JSON。
    ///
    /// `path` 为 [`InstanceWorkflow::path`]；路径中斜杠编码为 `%2F` 后请求。
    pub async fn read_instance_workflow(&self, path: &str) -> Result<Value, ComfyError> {
        let encoded = urlencoding::encode(path);
        self.get_json(&format!("/userdata/{encoded}"), &[]).await
    }
}

/// V2 列表项 → [`InstanceWorkflow`]（过滤目录与 `.index.json`）。
fn instance_workflow_from_v2(item: &Value) -> Option<InstanceWorkflow> {
    let path = item.get("path").and_then(Value::as_str)?;
    if item.get("type").and_then(Value::as_str) != Some("file") {
        return None;
    }
    if path.ends_with(".index.json") {
        return None;
    }
    Some(InstanceWorkflow {
        name: file_name_of(path),
        path: path.to_string(),
        size: item.get("size").and_then(Value::as_u64),
    })
}

/// V1 列表项 → [`InstanceWorkflow`]（path 相对 dir，需补 `workflows/` 前缀）。
fn instance_workflow_from_v1(item: &Value) -> Option<InstanceWorkflow> {
    let relative = item.get("path").and_then(Value::as_str)?;
    if relative.ends_with(".index.json") {
        return None;
    }
    Some(InstanceWorkflow {
        name: file_name_of(relative),
        path: format!("workflows/{relative}"),
        size: item.get("size").and_then(Value::as_u64),
    })
}

fn file_name_of(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_string()
}

#[cfg(test)]
#[path = "discovery_tests.rs"]
mod tests;
