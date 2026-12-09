//! OpenAI 创作 Provider：文生图（images/generations）与文生视频（videos）。
//!
//! 仅保留**业务功能**（任务提交 `submit_task` / 状态查询 `check_status`）；
//! 模型同步/管理由模型引擎 `ava-providers` 的 `create_model_source` 统一负责，
//! 本模块不再保留模型同步与内置模型兜底逻辑。

use async_trait::async_trait;
use base64::Engine;

use super::super::provider::CreativeProvider;
use super::super::types::{
    CreativeParams, CreativeStatus, CreativeTask, CreativeTaskType,
};

/// OpenAI 创作供应商（gpt-image / dall-e / sora）。
pub struct OpenAIProvider {
    pub id: String,
    pub api_key: String,
    pub base_url: String,
}

impl OpenAIProvider {
    fn model_or_default(params: &CreativeParams, task_type: CreativeTaskType) -> String {
        params.model.clone().unwrap_or_else(|| match task_type {
            CreativeTaskType::TextToVideo => "sora-2".to_string(),
            _ => "gpt-image-1".to_string(),
        })
    }

    fn image_size(model: &str, params: &CreativeParams) -> String {
        if let (Some(width), Some(height)) = (params.width, params.height) {
            return format!("{width}x{height}");
        }
        let ratio = params.aspect_ratio.as_deref().unwrap_or("1:1");
        let model_lower = model.to_lowercase();
        if model_lower.starts_with("dall-e-3") {
            match ratio {
                "16:9" | "4:3" => "1792x1024".to_string(),
                "9:16" | "3:4" => "1024x1792".to_string(),
                _ => "1024x1024".to_string(),
            }
        } else {
            match ratio {
                "16:9" | "4:3" => "1536x1024".to_string(),
                "9:16" | "3:4" => "1024x1536".to_string(),
                _ => "1024x1024".to_string(),
            }
        }
    }

    fn video_size(params: &CreativeParams) -> String {
        match params.aspect_ratio.as_deref() {
            Some("720P") => "1280x720".to_string(),
            Some("2K") => "2048x1152".to_string(),
            Some("9:16") => "720x1280".to_string(),
            Some("16:9") => "1280x720".to_string(),
            _ => "1920x1080".to_string(),
        }
    }

    fn extract_image_result(res_json: &serde_json::Value) -> Result<String, String> {
        let first = res_json["data"]
            .as_array()
            .and_then(|data| data.first())
            .ok_or_else(|| format!("No image data returned from OpenAI: {res_json:?}"))?;
        if let Some(url) = first["url"].as_str() {
            return Ok(url.to_string());
        }
        if let Some(b64_json) = first["b64_json"].as_str() {
            return Ok(format!("data:image/png;base64,{b64_json}"));
        }
        Err(format!(
            "OpenAI image response did not include url or b64_json: {res_json:?}"
        ))
    }

    async fn get_video_content_data_uri(&self, video_id: &str) -> Result<String, String> {
        let client = reqwest::Client::new();
        let url = format!(
            "{}/videos/{}/content",
            self.base_url.trim_end_matches('/'),
            video_id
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
            return Err(format!("OpenAI video content error ({status}): {error_text}"));
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|e| format!("Failed to read video content: {e}"))?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        Ok(format!("data:video/mp4;base64,{encoded}"))
    }
}

#[async_trait]
impl CreativeProvider for OpenAIProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn name(&self) -> &'static str {
        "openai"
    }

    async fn submit_task(
        &self,
        task_type: CreativeTaskType,
        params: CreativeParams,
    ) -> Result<String, String> {
        let client = reqwest::Client::new();
        let base_url = self.base_url.trim_end_matches('/');
        let model = Self::model_or_default(&params, task_type);

        let (url, body) = match task_type {
            CreativeTaskType::TextToImage => {
                let mut body = serde_json::json!({
                    "model": model,
                    "prompt": params.prompt,
                    "n": 1,
                    "size": Self::image_size(&model, &params)
                });
                if model.to_lowercase().starts_with("dall-e") {
                    body["response_format"] = serde_json::json!("url");
                }
                (format!("{base_url}/images/generations"), body)
            }
            CreativeTaskType::TextToVideo => (
                format!("{base_url}/videos"),
                serde_json::json!({
                    "model": model,
                    "prompt": params.prompt,
                    "seconds": params.duration.unwrap_or(6).to_string(),
                    "size": Self::video_size(&params)
                }),
            ),
            _ => {
                return Err(format!(
                    "OpenAI creative provider does not support {task_type:?} yet"
                ))
            }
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
            return Err(format!("OpenAI API Error ({status}): {error_text}"));
        }
        let res_json: serde_json::Value = response
            .json()
            .await
            .map_err(|e| format!("Failed to parse response: {e}"))?;
        match task_type {
            CreativeTaskType::TextToImage => Self::extract_image_result(&res_json),
            CreativeTaskType::TextToVideo => res_json["id"]
                .as_str()
                .map(std::string::ToString::to_string)
                .ok_or_else(|| format!("No video id returned from OpenAI: {res_json:?}")),
            _ => unreachable!(),
        }
    }

    async fn check_status(&self, task_id: &str) -> Result<CreativeTask, String> {
        if task_id.starts_with("http") || task_id.starts_with("data:") {
            return Ok(CreativeTask {
                id: task_id.to_string(),
                provider: self.name().to_string(),
                model: "openai-sync".to_string(),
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
        let url = format!("{}/videos/{}", self.base_url.trim_end_matches('/'), task_id);
        let response = client
            .get(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .send()
            .await
            .map_err(|e| format!("Request failed: {e}"))?;
        if !response.status().is_success() {
            let status = response.status();
            let error_text = response.text().await.unwrap_or_default();
            return Err(format!("OpenAI API Error ({status}): {error_text}"));
        }
        let res_json: serde_json::Value = response
            .json()
            .await
            .map_err(|e| format!("Failed to parse response: {e}"))?;
        let status_str = res_json["status"].as_str().unwrap_or("unknown");
        let status = match status_str {
            "queued" | "in_progress" | "running" | "processing" => CreativeStatus::Running,
            "completed" | "succeeded" => CreativeStatus::Completed,
            "failed" | "cancelled" => {
                let error = res_json["error"]["message"]
                    .as_str()
                    .or_else(|| res_json["error"].as_str())
                    .unwrap_or("Unknown OpenAI video error")
                    .to_string();
                CreativeStatus::Failed { failed: error }
            }
            _ => CreativeStatus::Pending,
        };
        let default_progress = if matches!(&status, CreativeStatus::Completed) {
            100.0
        } else {
            0.0
        };
        let progress = res_json["progress"].as_f64().unwrap_or(default_progress) as f32;
        let result_url = if matches!(&status, CreativeStatus::Completed) {
            Some(self.get_video_content_data_uri(task_id).await?)
        } else {
            None
        };
        Ok(CreativeTask {
            id: task_id.to_string(),
            provider: self.name().to_string(),
            model: res_json["model"]
                .as_str()
                .unwrap_or("openai-video")
                .to_string(),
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
