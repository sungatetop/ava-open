//! 阿里云 DashScope 创作 Provider：文生图/图生图/图编辑/文生视频/图生视频/TTS/ASR/驱动动画。
//!
//! 仅保留**业务功能**（任务提交 `submit_task` / 状态查询 `check_status`）；
//! 模型同步/管理由模型引擎 `ava-providers` 的 `create_model_source` 统一负责，
//! 本模块不再保留模型同步与相关模型逻辑。

use async_trait::async_trait;
use serde_json::{json, Value};

use super::super::file::get_file_data;
use super::super::provider::CreativeProvider;
use super::super::types::{
    CreativeParams, CreativeStatus, CreativeTask, CreativeTaskType,
};

/// 阿里云 DashScope 创作供应商。
pub struct AliyunProvider {
    pub id: String,
    pub api_key: String,
    /// 例如 `https://dashscope.aliyuncs.com/api/v1`。
    pub base_url: String,
}

impl AliyunProvider {
    fn default_model(task_type: CreativeTaskType) -> &'static str {
        match task_type {
            CreativeTaskType::TextToImage | CreativeTaskType::TextImageToImage => "qwen-image-max",
            CreativeTaskType::TextToSpeech => "cosyvoice-v1",
            CreativeTaskType::SpeechToText => "paraformer-v1",
            CreativeTaskType::ImageEdit => "qwen-image-edit-max",
            _ => "wan2.6-i2v-flash",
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
impl CreativeProvider for AliyunProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn name(&self) -> &'static str {
        "aliyun"
    }

    async fn submit_task(
        &self,
        task_type: CreativeTaskType,
        params: CreativeParams,
    ) -> Result<String, String> {
        let client = reqwest::Client::new();
        let model_id = Self::parse_model_id(params.model.as_deref(), task_type);
        let model_lower = model_id.to_lowercase();
        let base_api_url = self.base_url.trim_end_matches('/');

        let is_multimodal_endpoint = (model_lower.starts_with("qwen-image")
            || model_lower.contains("wan2.7"))
            && matches!(
                task_type,
                CreativeTaskType::TextToImage
                    | CreativeTaskType::TextImageToImage
                    | CreativeTaskType::ImageEdit
            );
        let is_tts = matches!(task_type, CreativeTaskType::TextToSpeech);
        let is_asr = matches!(task_type, CreativeTaskType::SpeechToText);
        let is_wanx_v2 = model_lower.contains("wanx2.");

        let resolved_image_path = if let Some(p) = &params.image_path {
            Some(get_file_data(p).await?)
        } else {
            None
        };
        // ASR 把 prompt 当作音频路径。
        let resolved_prompt_as_url = if is_asr {
            Some(get_file_data(&params.prompt).await?)
        } else {
            None
        };

        let url = match task_type {
            CreativeTaskType::TextToSpeech => {
                if model_lower.contains("cosyvoice") {
                    format!("{base_api_url}/services/audio/tts/cosyvoice-synthesis")
                } else {
                    format!("{base_api_url}/services/audio/tts/synthesis")
                }
            }
            CreativeTaskType::SpeechToText => {
                format!("{base_api_url}/services/audio/asr/transcription")
            }
            _ if is_multimodal_endpoint => format!(
                "{base_api_url}/services/aigc/multimodal-generation/generation"
            ),
            CreativeTaskType::TextToImage
            | CreativeTaskType::TextImageToImage
            | CreativeTaskType::ImageEdit => {
                if is_wanx_v2 && task_type == CreativeTaskType::ImageEdit {
                    format!("{base_api_url}/services/aigc/image2image/image-synthesis")
                } else {
                    format!("{base_api_url}/services/aigc/text2image/image-synthesis")
                }
            }
            CreativeTaskType::TextToVideo
            | CreativeTaskType::TextImageToVideo
            | CreativeTaskType::VideoEdit
            | CreativeTaskType::ReferenceToVideo => format!(
                "{base_api_url}/services/aigc/video-generation/video-synthesis"
            ),
            _ => {
                return Err(format!(
                    "Task type {task_type:?} not currently supported by Aliyun provider"
                ))
            }
        };

        let is_video_task = task_type.is_video();
        let resolution = if is_video_task {
            match params.aspect_ratio.as_deref() {
                Some("1080P") | Some("2K") => "1080P".to_string(),
                Some("720P") | Some("16:9") | Some("9:16") | Some("1:1") => "720P".to_string(),
                _ => "720P".to_string(),
            }
        } else if let (Some(w), Some(h)) = (params.width, params.height) {
            format!("{w}*{h}")
        } else {
            match params.aspect_ratio.as_deref() {
                Some("1:1") => "1024*1024".to_string(),
                Some("16:9") => "1280*720".to_string(),
                Some("9:16") => "720*1280".to_string(),
                _ => "1024*1024".to_string(),
            }
        };

        let body = if is_multimodal_endpoint {
            let mut content = Vec::new();
            if let Some(img) = &resolved_image_path {
                content.push(json!({ "image": img }));
            }
            content.push(json!({ "text": params.prompt }));
            json!({
                "model": model_id,
                "input": { "messages": [{ "role": "user", "content": content }] },
                "parameters": { "size": resolution, "n": 1 }
            })
        } else if is_tts {
            json!({
                "model": model_id,
                "input": { "text": params.prompt },
                "parameters": { "voice": params.camera_control.unwrap_or_else(|| "longxiaochun".to_string()) }
            })
        } else if is_asr {
            json!({
                "model": model_id,
                "input": { "file_urls": [resolved_prompt_as_url] }
            })
        } else {
            match task_type {
                CreativeTaskType::TextToImage => json!({
                    "model": model_id,
                    "input": { "prompt": params.prompt },
                    "parameters": { "style": "<auto>", "size": resolution, "n": 1 }
                }),
                CreativeTaskType::TextImageToImage => json!({
                    "model": model_id,
                    "input": { "prompt": params.prompt, "ref_img": resolved_image_path },
                    "parameters": { "style": "<auto>", "size": resolution, "n": 1 }
                }),
                CreativeTaskType::ImageEdit => {
                    if is_wanx_v2 {
                        json!({
                            "model": model_id,
                            "input": {
                                "prompt": params.prompt,
                                "base_image_url": resolved_image_path,
                                "function": "description_edit"
                            },
                            "parameters": { "n": 1 }
                        })
                    } else {
                        json!({
                            "model": model_id,
                            "input": { "prompt": params.prompt, "ref_img": resolved_image_path },
                            "parameters": { "size": resolution, "n": 1 }
                        })
                    }
                }
                CreativeTaskType::TextToVideo => {
                    let mut input = json!({ "prompt": params.prompt });
                    if model_lower.contains("wan2.7") {
                        input["media"] = json!([]);
                    }
                    json!({
                        "model": model_id,
                        "input": input,
                        "parameters": { "duration": params.duration.unwrap_or(5), "resolution": resolution }
                    })
                }
                CreativeTaskType::TextImageToVideo => {
                    let input = if let Some(img) = &resolved_image_path {
                        json!({
                            "prompt": params.prompt,
                            "media": [{ "type": "first_frame", "url": img }]
                        })
                    } else {
                        return Err("image_path is required for TextImageToVideo task".to_string());
                    };
                    json!({
                        "model": model_id,
                        "input": input,
                        "parameters": { "duration": params.duration.unwrap_or(5), "resolution": resolution }
                    })
                }
                CreativeTaskType::ReferenceToVideo
                | CreativeTaskType::VideoEdit => {
                    let input = if let Some(media) = &resolved_image_path {
                        json!({
                            "prompt": params.prompt,
                            "media": [{ "type": "reference_image", "url": media }]
                        })
                    } else {
                        return Err(format!("image_path is required for {task_type:?} task"));
                    };
                    json!({
                        "model": model_id,
                        "input": input,
                        "parameters": { "duration": params.duration.unwrap_or(5), "resolution": resolution }
                    })
                }
                _ => {
                    return Err(format!(
                        "Task type {task_type:?} not currently implemented in body construction for Aliyun"
                    ))
                }
            }
        };

        let mut request = client
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key));
        let is_async = !model_lower.starts_with("qwen-image") && !is_tts;
        if is_async {
            request = request.header("X-DashScope-Async", "enable");
        }

        let response = request
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("Request failed: {e}"))?;
        if !response.status().is_success() {
            let status = response.status();
            let error_text = response.text().await.unwrap_or_default();
            return Err(format!("Aliyun API Error ({status}): {error_text}"));
        }
        let res_json: Value = response
            .json()
            .await
            .map_err(|e| format!("Failed to parse response: {e}"))?;

        if !is_async {
            if task_type == CreativeTaskType::TextToSpeech {
                let audio_url = res_json["output"]["audio_url"]
                    .as_str()
                    .ok_or_else(|| format!("No audio URL in response: {res_json:?}"))?;
                Ok(audio_url.to_string())
            } else {
                let image_url = res_json["output"]["choices"][0]["message"]["content"][0]["image"]
                    .as_str()
                    .ok_or_else(|| {
                        format!("No image URL in synchronous response: {res_json:?}")
                    })?;
                Ok(image_url.to_string())
            }
        } else if let Some(task_id) = res_json["output"]["task_id"].as_str() {
            Ok(task_id.to_string())
        } else {
            Err(format!(
                "No task_id returned from Aliyun DashScope: {res_json:?}"
            ))
        }
    }

    async fn check_status(&self, task_id: &str) -> Result<CreativeTask, String> {
        if task_id.starts_with("http") || task_id.starts_with("data:") {
            return Ok(CreativeTask {
                id: task_id.to_string(),
                provider: self.name().to_string(),
                model: "aliyun-sync".to_string(),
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
        let url = format!("{}/tasks/{}", self.base_url.trim_end_matches('/'), task_id);
        let response = client
            .get(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .send()
            .await
            .map_err(|e| format!("Request failed: {e}"))?;
        if !response.status().is_success() {
            let status = response.status();
            let error_text = response.text().await.unwrap_or_default();
            return Err(format!("Aliyun API Error ({status}): {error_text}"));
        }
        let res_json: Value = response
            .json()
            .await
            .map_err(|e| format!("Failed to parse response: {e}"))?;
        let status_str = res_json["output"]["TaskStatus"]
            .as_str()
            .unwrap_or("Unknown");
        let status = match status_str {
            "PENDING" | "RUNNING" => CreativeStatus::Running,
            "SUCCEEDED" => CreativeStatus::Completed,
            "FAILED" => CreativeStatus::Failed {
                failed: res_json["output"]["message"]
                    .as_str()
                    .unwrap_or("Unknown error")
                    .to_string(),
            },
            _ => CreativeStatus::Pending,
        };
        let result_url = if let Some(results) = res_json["output"]["results"].as_array() {
            results.first()
                .and_then(|r| r["url"].as_str().or_else(|| r["video_url"].as_str()))
                .map(std::string::ToString::to_string)
        } else if let Some(video_url) = res_json["output"]["video_url"].as_str() {
            Some(video_url.to_string())
        } else if let Some(audio_url) = res_json["output"]["audio_url"].as_str() {
            Some(audio_url.to_string())
        } else if let Some(transcriptions) = res_json["output"]["transcriptions"].as_array() {
            transcriptions.first()
                .and_then(|t| t["transcription_url"].as_str())
                .map(std::string::ToString::to_string)
        } else {
            None
        };
        Ok(CreativeTask {
            id: task_id.to_string(),
            provider: self.name().to_string(),
            model: "aliyun-async".to_string(),
            task_type: CreativeTaskType::TextToImage,
            status,
            progress: if status_str == "SUCCEEDED" { 100.0 } else { 0.0 },
            result_url,
            result_text: None,
            local_path: None,
            prompt: String::new(),
        })
    }
}
