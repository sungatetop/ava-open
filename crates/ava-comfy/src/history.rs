//! 执行历史的纯解析：终态判定、错误提取、产物收集（全部可单测）。
//!
//! 实测契约（ComfyUI 0.37.4，设计文档 §2 F4/F5/F6）：
//! - 终态判定用 `status.status_str ∈ {"success","error"}`；**不能用 `completed`**
//!   （error 条目 `completed=false`，依赖它会导致永久轮询）；
//! - 失败原因在 `status.messages` 的 `["execution_error", {node_type, exception_message}]`；
//! - 产物在 `outputs[*].{images,gifs,video,videos,audio}`，元素含 filename/subfolder/type；
//!   注意 ComfyUI 核心 `SaveVideo` 把 `.mp4` 产物记录在 `images` 键下（附
//!   `animated: [bool]`），需按扩展名二次归类为视频。

use serde_json::Value;

/// 产物类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputKind {
    /// 图片（SaveImage 等）。
    Image,
    /// 视频（VHS_VideoCombine 的 gifs / SaveVideo 的 video）。
    Video,
    /// 音频（SaveAudio）。
    Audio,
}

impl OutputKind {
    /// 类别 → history outputs 中的字段名集合（同一产物可能落在不同键下）。
    pub fn history_keys(self) -> &'static [&'static str] {
        match self {
            Self::Image => &["images"],
            Self::Video => &["gifs", "video", "videos"],
            Self::Audio => &["audio"],
        }
    }
}

/// 单个产物文件描述（`/view` 下载参数）。
#[derive(Debug, Clone)]
pub struct OutputFile {
    /// 产出该文件的节点 id。
    pub node_id: String,
    /// 产物类别。
    pub kind: OutputKind,
    /// 服务端文件名。
    pub filename: String,
    /// 服务端子目录（可为空）。
    pub subfolder: String,
    /// comfy 存储分区：output / temp / input。
    pub file_type: String,
}

/// 终态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalStatus {
    /// 执行成功。
    Success,
    /// 执行失败（详情见 [`execution_error`]）。
    Error,
}

/// 执行期失败详情。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionFailure {
    /// 失败节点类型（如 `LoadImage`）。
    pub node_type: String,
    /// 异常消息。
    pub message: String,
}

/// 终态判定：`status.status_str ∈ {"success","error"}`；未入库/执行中返回 [`None`]。
pub fn terminal_status(entry: &Value) -> Option<TerminalStatus> {
    let status_str = entry.get("status")?.get("status_str")?.as_str()?;
    match status_str {
        "success" => Some(TerminalStatus::Success),
        "error" => Some(TerminalStatus::Error),
        _ => None,
    }
}

/// 提取 `execution_error`（node_type + exception_message）；成功终态返回 [`None`]。
pub fn execution_error(entry: &Value) -> Option<ExecutionFailure> {
    let messages = entry.get("status")?.get("messages")?.as_array()?;
    for message in messages {
        let Some(parts) = message.as_array() else {
            continue;
        };
        if parts.first().and_then(Value::as_str) != Some("execution_error") {
            continue;
        }
        let Some(detail) = parts.get(1) else {
            continue;
        };
        let node_type = detail
            .get("node_type")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let message = detail
            .get("exception_message")
            .and_then(Value::as_str)
            .unwrap_or("unknown execution error");
        return Some(ExecutionFailure {
            node_type: node_type.to_string(),
            message: message.to_string(),
        });
    }
    None
}

/// 全量收集各节点产物（不做数量截断；顺序按 outputs 键序）。
pub fn collect_outputs(entry: &Value) -> Vec<OutputFile> {
    let mut files = Vec::new();
    let Some(outputs) = entry.get("outputs").and_then(Value::as_object) else {
        return files;
    };
    for (node_id, node_output) in outputs {
        for kind in [OutputKind::Image, OutputKind::Video, OutputKind::Audio] {
            for key in kind.history_keys() {
                let Some(items) = node_output.get(key).and_then(Value::as_array) else {
                    continue;
                };
                for item in items {
                    let Some(filename) = item.get("filename").and_then(Value::as_str) else {
                        continue;
                    };
                    // `SaveVideo` 把 `.mp4` 记录在 `images` 键下（实测 0.37.4），
                    // 按扩展名二次归类；其余键维持键名推断的类别。
                    let kind = if *key == "images" && is_video_filename(filename) {
                        OutputKind::Video
                    } else {
                        kind
                    };
                    files.push(OutputFile {
                        node_id: node_id.clone(),
                        kind,
                        filename: filename.to_string(),
                        subfolder: item
                            .get("subfolder")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        file_type: item
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("output")
                            .to_string(),
                    });
                }
            }
        }
    }
    files
}

/// 视频类文件扩展名判定（`images` 键下二次归类用）。
fn is_video_filename(filename: &str) -> bool {
    let lower = filename.to_lowercase();
    [".mp4", ".webm", ".mov", ".avi", ".mkv"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;
