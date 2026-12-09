//! 火山引擎（Ark 方舟）创作 Provider：图像生成与视频生成。
//!
//! - 图像（文生图/图生图/图像编辑）：`POST {base}/images/generations`
//!   （OpenAI 兼容，同步返回结果 URL）；seedream 的参考图经 `image` 数组传入
//!   （https URL 或 base64 data URI）。
//! - 视频（文生视频/图生视频/参考生视频/视频编辑）：`POST {base}/contents/generations/tasks`
//!   （异步任务：提交返回任务 id，轮询 `GET .../tasks/{id}` 至终态，
//!   `content.video_url` 为结果地址）。
//!
//! 仅保留**业务功能**（任务提交 `submit_task` / 状态查询 `check_status`）；
//! 模型同步/管理由模型引擎 `ava-providers` 的 `create_model_source` 统一负责，
//! 本模块不保留模型同步逻辑。

use async_trait::async_trait;
use serde_json::{json, Value};

use super::super::file::get_file_data;
use super::super::provider::CreativeProvider;
use super::super::types::{CreativeParams, CreativeStatus, CreativeTask, CreativeTaskType};

/// 火山引擎创作供应商（seedream 图像 / seedance 视频）。
pub struct VolcEngineProvider {
    pub id: String,
    pub api_key: String,
    pub base_url: String,
}

/// seedream 输出规格：显式宽高优先，否则按宽高比映射到 Ark 支持的分辨率档位。
fn image_size(params: &CreativeParams) -> String {
    if let (Some(width), Some(height)) = (params.width, params.height) {
        return format!("{width}x{height}");
    }
    match params.aspect_ratio.as_deref() {
        Some("16:9") => "1280x720",
        Some("9:16") => "720x1280",
        Some("4:3") => "1152x864",
        Some("3:4") => "864x1152",
        Some("21:9") => "1512x648",
        _ => "1024x1024",
    }
    .to_string()
}

/// 缺省模型（仅当 `params.model` 为空时兜底；正常路径由创作 UI 传入所选模型）。
fn default_model(task_type: CreativeTaskType) -> &'static str {
    if task_type.is_video() {
        "doubao-seedance-1-0-pro-250528"
    } else {
        "doubao-seedream-4-0-250828"
    }
}

/// 剥离 `provider:model` 前缀（模型记录 id 形如 `volcengine:doubao-seedream-...`）。
fn parse_model_id(raw: Option<&str>, task_type: CreativeTaskType) -> String {
    let raw = raw.unwrap_or("");
    if raw.contains(':') {
        raw.split(':').nth(1).unwrap_or(raw).to_string()
    } else if !raw.is_empty() {
        raw.to_string()
    } else {
        default_model(task_type).to_string()
    }
}

/// 构造 Ark 视频任务的 `content[]` 多模态数组：文本提示 + 可选源视频/首帧图。
///
/// 视频编辑以 `reference_video` 角色传入源视频；其余图像输入一律作 `first_frame`。
fn video_content(
    prompt: &str,
    image: Option<&str>,
    video: Option<&str>,
) -> Vec<Value> {
    let mut content = vec![json!({ "type": "text", "text": prompt })];
    if let Some(v) = video {
        content.push(json!({
            "type": "video_url",
            "video_url": { "url": v },
            "role": "reference_video"
        }));
    } else if let Some(img) = image {
        content.push(json!({
            "type": "image_url",
            "image_url": { "url": img },
            "role": "first_frame"
        }));
    }
    content
}

impl VolcEngineProvider {
    /// 构造一个新的火山引擎创作 Provider。
    pub fn new(id: String, api_key: String, base_url: String) -> Self {
        Self { id, api_key, base_url }
    }

    /// 将输入媒体（本地路径 / URL / data URI）解析为 Ark 可用的引用形式。
    async fn resolve_media(path: &Option<String>) -> Result<Option<String>, String> {
        match path {
            Some(p) => Ok(Some(get_file_data(p).await?)),
            None => Ok(None),
        }
    }

    /// 提交图像任务（OpenAI 兼容同步接口，返回结果 URL）。
    async fn submit_image(
        &self,
        client: &reqwest::Client,
        base_url: &str,
        model: &str,
        params: &CreativeParams,
    ) -> Result<String, String> {
        let image = Self::resolve_media(&params.image_path).await?;
        let mut body = json!({
            "model": model,
            "prompt": params.prompt,
            "size": image_size(params),
            "response_format": "url",
            "watermark": false,
        });
        if let Some(ref_img) = image {
            // 图生图/图像编辑：参考图数组（首图为主参考，seedream 支持多图）。
            body["image"] = json!([ref_img]);
        }
        let url = format!("{base_url}/images/generations");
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
            return Err(format!("VolcEngine API Error ({status}): {error_text}"));
        }
        let res_json: Value = response
            .json()
            .await
            .map_err(|e| format!("Failed to parse response: {e}"))?;
        res_json["data"]
            .as_array()
            .and_then(|data| data.first())
            .and_then(|first| first["url"].as_str())
            .map(std::string::ToString::to_string)
            .ok_or_else(|| format!("No image url returned from VolcEngine: {res_json:?}"))
    }

    /// 提交视频任务（异步，返回 Ark 任务 id）。
    async fn submit_video(
        &self,
        client: &reqwest::Client,
        base_url: &str,
        model: &str,
        params: &CreativeParams,
        task_type: CreativeTaskType,
    ) -> Result<String, String> {
        let image = Self::resolve_media(&params.image_path).await?;
        let video = Self::resolve_media(&params.video_path).await?;
        if task_type == CreativeTaskType::VideoEdit && video.is_none() {
            return Err("video_path is required for video_edit".to_string());
        }
        let content = video_content(&params.prompt, image.as_deref(), video.as_deref());
        let body = json!({ "model": model, "content": content });
        let url = format!("{base_url}/contents/generations/tasks");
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
            return Err(format!("VolcEngine API Error ({status}): {error_text}"));
        }
        let res_json: Value = response
            .json()
            .await
            .map_err(|e| format!("Failed to parse response: {e}"))?;
        res_json["id"]
            .as_str()
            .map(std::string::ToString::to_string)
            .ok_or_else(|| format!("No task id returned from VolcEngine: {res_json:?}"))
    }
}

#[async_trait]
impl CreativeProvider for VolcEngineProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn name(&self) -> &'static str {
        "volcengine"
    }

    async fn submit_task(
        &self,
        task_type: CreativeTaskType,
        params: CreativeParams,
    ) -> Result<String, String> {
        let client = reqwest::Client::new();
        let base_url = self.base_url.trim_end_matches('/');
        let model = parse_model_id(params.model.as_deref(), task_type);
        if task_type.is_image() {
            return self.submit_image(&client, base_url, &model, &params).await;
        }
        if task_type.is_video() {
            return self
                .submit_video(&client, base_url, &model, &params, task_type)
                .await;
        }
        Err(format!("VolcEngine does not support {task_type:?} yet"))
    }

    async fn check_status(&self, task_id: &str) -> Result<CreativeTask, String> {
        // 图像任务同步返回 URL（http/data: 前缀），直接视为已完成。
        if task_id.starts_with("http") || task_id.starts_with("data:") {
            return Ok(CreativeTask {
                id: task_id.to_string(),
                provider: self.name().to_string(),
                model: "volcengine-sync".to_string(),
                task_type: CreativeTaskType::TextToImage,
                status: CreativeStatus::Completed,
                progress: 100.0,
                result_url: Some(task_id.to_string()),
                result_text: None,
                local_path: None,
                prompt: String::new(),
            });
        }
        let client = reqwest::Client::new();
        let url = format!(
            "{}/contents/generations/tasks/{}",
            self.base_url.trim_end_matches('/'),
            task_id
        );
        let response = client
            .get(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .send()
            .await
            .map_err(|e| format!("Request failed: {e}"))?;
        if !response.status().is_success() {
            let status = response.status();
            let error_text = response.text().await.unwrap_or_default();
            return Err(format!("VolcEngine API Error ({status}): {error_text}"));
        }
        let res_json: Value = response
            .json()
            .await
            .map_err(|e| format!("Failed to parse response: {e}"))?;
        let status = match res_json["status"].as_str().unwrap_or("unknown") {
            "queued" | "running" => CreativeStatus::Running,
            "succeeded" => CreativeStatus::Completed,
            "failed" | "cancelled" => CreativeStatus::Failed {
                failed: res_json["error"]["message"]
                    .as_str()
                    .or_else(|| res_json["error"].as_str())
                    .unwrap_or("Unknown VolcEngine task error")
                    .to_string(),
            },
            _ => CreativeStatus::Pending,
        };
        let progress = if matches!(status, CreativeStatus::Completed) {
            100.0
        } else {
            0.0
        };
        let result_url = if matches!(status, CreativeStatus::Completed) {
            res_json["content"]["video_url"]
                .as_str()
                .map(std::string::ToString::to_string)
        } else {
            None
        };
        Ok(CreativeTask {
            id: task_id.to_string(),
            provider: self.name().to_string(),
            model: res_json["model"].as_str().unwrap_or("volcengine-video").to_string(),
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

#[cfg(test)]
#[path = "volcengine_tests.rs"]
mod tests;
