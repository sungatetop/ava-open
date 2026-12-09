//! MiniMax 创作 Provider：文生视频 / 图生视频 / 参考生视频。
//!
//! 支持两代接口：
//! - **v1**（Hailuo 系列，如 `MiniMax-Hailuo-2.3`）：`POST /v1/video_generation`，
//!   图片用独立字段 `first_frame_image`；查询 `GET /v1/query/video_generation?task_id=`。
//! - **v2**（MiniMax-H3）：`POST /v2/video_generation`，多模态 `content[]` 数组
//!   （`text` / `image_url` + `role`），2K 直出；查询
//!   `GET /v2/query/video_generation/{task_id}`（path 参数）。
//!
//! 仅保留**业务功能**（任务提交 `submit_task` / 状态查询 `check_status`）；
//! 模型同步/管理由模型引擎 `ava-providers` 的 `create_model_source` 统一负责，
//! 本模块不再保留模型同步与内置模型兜底逻辑。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::json;

use super::super::file::get_file_data;
use super::super::provider::CreativeProvider;
use super::super::types::{
    CreativeParams, CreativeStatus, CreativeTask, CreativeTaskType,
};

/// MiniMax 创作供应商（海螺视频生成）。
pub struct MiniMaxProvider {
    pub id: String,
    pub api_key: String,
    pub base_url: String,
    /// 最近一次提交是否走 v2 接口（供 `check_status` 选择查询端点）。
    last_used_v2: Arc<AtomicBool>,
}

/// v2 模型（MiniMax-H3 系列）走新一代 `content[]` 接口。
fn is_v2_model(model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    m.starts_with("minimax-h3") || m.contains("h3")
}

/// 将 `image_path`（本地路径 / URL / data URI）解析为可用的公网 URL。
///
/// v2 接口要求媒体为公网 URL（总大小 ≤ 64MB，大文件勿用 Base64）。
/// 本地文件转为 data URI（小图可用）；URL / data URI 原样返回。
async fn resolve_media_url(image_path: &Option<String>) -> Result<Option<String>, String> {
    match image_path {
        Some(p) => Ok(Some(get_file_data(p).await?)),
        None => Ok(None),
    }
}

impl MiniMaxProvider {
    fn default_model(task_type: CreativeTaskType) -> &'static str {
        match task_type {
            CreativeTaskType::TextToVideo
            | CreativeTaskType::TextImageToVideo
            | CreativeTaskType::ReferenceToVideo => "MiniMax-Hailuo-2.3",
            _ => "MiniMax-Hailuo-2.3",
        }
    }

    fn parse_model_id(raw: Option<&str>, task_type: CreativeTaskType) -> String {
        let raw = raw.unwrap_or("");
        if raw.contains(':') {
            raw.split(':').nth(1).unwrap_or(raw).to_string()
        } else if !raw.is_empty() {
            raw.to_string()
        } else {
            Self::default_model(task_type).to_string()
        }
    }
}

#[async_trait]
impl CreativeProvider for MiniMaxProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn name(&self) -> &'static str {
        "minimax"
    }

    async fn submit_task(
        &self,
        task_type: CreativeTaskType,
        params: CreativeParams,
    ) -> Result<String, String> {
        // 仅支持视频生成任务。
        if !task_type.is_video() {
            return Err(format!(
                "MiniMax only supports video generation currently (got {task_type:?})"
            ));
        }
        let client = reqwest::Client::new();
        let model_id = Self::parse_model_id(params.model.as_deref(), task_type);
        let base_url = self.base_url.trim_end_matches('/');
        let duration = params.duration.unwrap_or(5);
        let ratio = params
            .aspect_ratio
            .clone()
            .unwrap_or_else(|| "16:9".to_string());
        let image = resolve_media_url(&params.image_path).await?;
        let video = resolve_media_url(&params.video_path).await?;

        let (url, body, use_v2) = if is_v2_model(&model_id) {
            // ---- v2：content[] 多模态数组 ----
            let mut content = vec![json!({ "type": "text", "text": params.prompt })];
            match task_type {
                CreativeTaskType::TextToVideo => {
                    // 纯文生视频：仅 text 元素。
                }
                CreativeTaskType::TextImageToVideo => {
                    let url = image.ok_or_else(|| {
                        "image_path is required for text_image_to_video (v2)".to_string()
                    })?;
                    content.push(json!({
                        "type": "image_url",
                        "image_url": { "url": url },
                        "role": "first_frame"
                    }));
                }
                CreativeTaskType::ReferenceToVideo => {
                    let url = image.ok_or_else(|| {
                        "image_path is required for reference_to_video (v2)".to_string()
                    })?;
                    content.push(json!({
                        "type": "image_url",
                        "image_url": { "url": url },
                        "role": "reference_image"
                    }));
                }
                CreativeTaskType::VideoEdit => {
                    // H3 视频再生成：必须且只能包含一个 `role=base_video` 源视频。
                    let url = video.ok_or_else(|| {
                        "video_path is required for video_edit (v2, base_video)".to_string()
                    })?;
                    content.push(json!({
                        "type": "video_url",
                        "video_url": { "url": url },
                        "role": "base_video"
                    }));
                }
                _ => {}
            }
            let mut body = json!({
                "model": model_id,
                "content": content,
                "resolution": "2K",
                "duration": duration,
            });
            if task_type == CreativeTaskType::TextToVideo {
                body["ratio"] = json!(ratio);
            }
            (
                format!("{base_url}/v2/video_generation"),
                body,
                true,
            )
        } else {
            // ---- v1：Hailuo，独立字段 ----
            let body = match task_type {
                CreativeTaskType::TextToVideo => json!({
                    "model": model_id,
                    "prompt": params.prompt,
                    "duration": duration,
                    "resolution": "1080P"
                }),
                CreativeTaskType::TextImageToVideo => json!({
                    "model": model_id,
                    "prompt": params.prompt,
                    "first_frame_image": image.ok_or_else(|| {
                        "image_path is required for text_image_to_video (v1)".to_string()
                    })?,
                    "duration": duration,
                    "resolution": "1080P"
                }),
                _ => {
                    return Err(format!(
                        "MiniMax v1 does not support {task_type:?} (use MiniMax-H3 / v2)"
                    ))
                }
            };
            (
                format!("{base_url}/video_generation"),
                body,
                false,
            )
        };

        let response = client
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("Request failed: {e}"))?;
        if !response.status().is_success() {
            let status = response.status();
            let error_text = response.text().await.unwrap_or_default();
            return Err(format!("MiniMax API Error ({status}): {error_text}"));
        }
        let res_json: serde_json::Value = response
            .json()
            .await
            .map_err(|e| format!("Failed to parse response: {e}"))?;
        if let Some(task_id) = res_json["task_id"].as_str() {
            self.last_used_v2.store(use_v2, Ordering::Relaxed);
            Ok(task_id.to_string())
        } else {
            Err(format!("No task_id returned from MiniMax: {res_json:?}"))
        }
    }

    async fn check_status(&self, task_id: &str) -> Result<CreativeTask, String> {
        let client = reqwest::Client::new();
        let base_url = self.base_url.trim_end_matches('/');
        let use_v2 = self.last_used_v2.load(Ordering::Relaxed);
        let url = if use_v2 {
            format!("{base_url}/v2/query/video_generation/{task_id}")
        } else {
            format!(
                "{base_url}/query/video_generation?task_id={task_id}"
            )
        };
        let response = client
            .get(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .send()
            .await
            .map_err(|e| format!("Request failed: {e}"))?;
        if !response.status().is_success() {
            let status = response.status();
            let error_text = response.text().await.unwrap_or_default();
            return Err(format!("MiniMax API Error ({status}): {error_text}"));
        }
        let res_json: serde_json::Value = response
            .json()
            .await
            .map_err(|e| format!("Failed to parse response: {e}"))?;
        // v2 结果包裹在 `task` 对象内；v1 直接在顶层。
        let task = if use_v2 {
            res_json.get("task").cloned().unwrap_or(res_json)
        } else {
            res_json
        };
        let status_str = task["status"].as_str().unwrap_or("Unknown");
        let status = match status_str {
            "Preparing" | "Queueing" | "Processing" | "queued" | "running" => {
                CreativeStatus::Running
            }
            "Success" | "succeeded" => CreativeStatus::Completed,
            "Fail" | "failed" | "cancelled" => CreativeStatus::Failed {
                failed: task["error_msg"]
                    .as_str()
                    .or_else(|| task["error"]["message"].as_str())
                    .unwrap_or("Unknown error")
                    .to_string(),
            },
            _ => CreativeStatus::Pending,
        };
        let progress = task["progress"].as_f64().unwrap_or(0.0) as f32;
        // v2 输出在 task.content.url；v1 在顶层 file_url。
        let result_url = task["content"]["url"]
            .as_str()
            .map(std::string::ToString::to_string)
            .or_else(|| task["file_url"].as_str().map(std::string::ToString::to_string));
        Ok(CreativeTask {
            id: task_id.to_string(),
            provider: self.name().to_string(),
            model: task["model"].as_str().unwrap_or("Unknown").to_string(),
            task_type: CreativeTaskType::TextToVideo,
            status,
            progress,
            result_url,
            result_text: None,
            local_path: None,
            prompt: String::new(),
        })
    }
}

impl MiniMaxProvider {
    /// 构造一个新的 MiniMax 创作 Provider。
    pub fn new(id: String, api_key: String, base_url: String) -> Self {
        Self {
            id,
            api_key,
            base_url,
            last_used_v2: Arc::new(AtomicBool::new(false)),
        }
    }
}

#[cfg(test)]
#[path = "minimax_tests.rs"]
mod tests;
