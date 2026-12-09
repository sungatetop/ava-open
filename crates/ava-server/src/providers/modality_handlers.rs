//! 非文本模态（图像/视频）供应商任务 handler 注册表（P1-e-2）。
//!
//! 以模型为中心的模态任务分发：先按 provider_name 查专用 handler
//! （DashScope wanx 文生图、智谱 cogvideox 文生视频），无专用实现时回退
//! 生效协议通用实现（openai → images/generations 兼容路径），仍无则报
//! 「该供应商暂不支持此模态」而非静默失败。
//!
//! 分发形态为**封闭枚举**而非 `dyn trait`：项目规范避免 `#[async_trait]`，
//! 而 RPITIT 方法不满足 dyn 兼容，封闭枚举即注册表的全部形态。
//! 复杂创作编排（多任务类型/TTS/ASR 等）仍由 `ava-creative` 承担（P1-f
//! 切换数据源），本模块只承载模型引擎侧的最小任务分发契约。

use serde_json::{json, Value};

use ava_providers::transport::transport_client;

/// 非文本模态类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modality {
    /// 图像生成。
    Image,
    /// 视频生成。
    Video,
}

impl Modality {
    /// 中文名（错误提示用）。
    pub fn label(&self) -> &'static str {
        match self {
            Self::Image => "图像",
            Self::Video => "视频",
        }
    }
}

/// 模态任务路由目标（`ProviderRouter::resolve_modality_target` 产物）。
#[derive(Debug, Clone)]
pub struct ModalityTarget {
    pub provider_name: String,
    pub model_id: String,
    /// 生效协议（openai/dashscope/...）。
    pub protocol: String,
    /// 生效 base_url。
    pub base_url: String,
}

/// 模态任务提交参数（最小集）。
#[derive(Debug, Clone)]
pub struct ModalityRequest {
    pub model_id: String,
    pub prompt: String,
    /// 可选参考图（URL / data URI）。
    pub image_url: Option<String>,
    /// 厂商透传参数（size / n / duration 等）；空对象用各 handler 缺省。
    pub extra: Value,
}

/// 模态任务状态（`poll` 结果）。
#[derive(Debug, Clone, PartialEq)]
pub enum ModalityStatus {
    Pending,
    Succeeded { urls: Vec<String> },
    Failed { error: String },
}

/// 模态任务 handler（封闭枚举分发）。
#[derive(Debug, Clone)]
pub enum ModalityHandler {
    /// DashScope wanx 文生图（异步任务：submit 返回 task_id）。
    DashScopeImage(DashScopeImageHandler),
    /// 智谱 cogvideox 文生视频（异步任务）。
    ZhipuVideo(ZhipuVideoHandler),
    /// OpenAI images 兼容路径（openai 协议通用回退，同步返回资源）。
    OpenAiImages(OpenAiImagesHandler),
}

impl ModalityHandler {
    /// 提交任务。异步 handler 返回 `task_id`；同步 handler 直接返回资源
    /// URL（`http(s):` 或 `data:` 前缀，`poll` 对其恒为 Succeeded）。
    pub async fn submit(&self, req: &ModalityRequest) -> Result<String, String> {
        match self {
            Self::DashScopeImage(h) => h.submit(req).await,
            Self::ZhipuVideo(h) => h.submit(req).await,
            Self::OpenAiImages(h) => h.submit(req).await,
        }
    }

    /// 轮询任务状态。
    pub async fn poll(&self, task_id: &str) -> Result<ModalityStatus, String> {
        match self {
            Self::DashScopeImage(h) => h.poll(task_id).await,
            Self::ZhipuVideo(h) => h.poll(task_id).await,
            Self::OpenAiImages(h) => h.poll(task_id).await,
        }
    }

    /// 取消任务（供应商不支持时返回明确错误）。
    pub async fn cancel(&self, task_id: &str) -> Result<(), String> {
        match self {
            Self::DashScopeImage(h) => h.cancel(task_id).await,
            Self::ZhipuVideo(h) => h.cancel(task_id).await,
            Self::OpenAiImages(h) => h.cancel(task_id).await,
        }
    }
}

/// 解析模态 handler：provider 专用注册表 → 生效协议通用回退 → 明确报错。
pub fn resolve_handler(
    target: &ModalityTarget,
    modality: Modality,
    api_key: Option<&str>,
) -> Result<ModalityHandler, String> {
    let provider = target.provider_name.to_ascii_lowercase();
    match (provider.as_str(), modality) {
        ("dashscope", Modality::Image) => Ok(ModalityHandler::DashScopeImage(
            DashScopeImageHandler::new(target.base_url.clone(), api_key.unwrap_or_default()),
        )),
        ("zhipu", Modality::Video) => Ok(ModalityHandler::ZhipuVideo(ZhipuVideoHandler::new(
            target.base_url.clone(),
            api_key.unwrap_or_default(),
        ))),
        (_, Modality::Image) if target.protocol == "openai" => Ok(ModalityHandler::OpenAiImages(
            OpenAiImagesHandler::new(target.base_url.clone(), api_key.map(str::to_string)),
        )),
        (_, m) => Err(format!(
            "供应商 {} 暂不支持{}生成",
            target.provider_name,
            m.label()
        )),
    }
}

/// compatible-mode 端点 → DashScope 原生 API base（异步任务走原生域）。
fn dashscope_native_base(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    if trimmed.ends_with("/compatible-mode/v1") {
        "https://dashscope.aliyuncs.com/api/v1".to_string()
    } else {
        trimmed.to_string()
    }
}

/// DashScope 文生图异步任务 handler（wanx / qwen-image 系列）。
#[derive(Debug, Clone)]
pub struct DashScopeImageHandler {
    base_url: String,
    api_key: String,
}

impl DashScopeImageHandler {
    pub fn new(base_url: String, api_key: &str) -> Self {
        Self {
            base_url: dashscope_native_base(&base_url),
            api_key: api_key.to_string(),
        }
    }

    async fn submit(&self, req: &ModalityRequest) -> Result<String, String> {
        let mut input = json!({ "prompt": req.prompt });
        if let Some(img) = &req.image_url {
            input["ref_img"] = json!(img);
        }
        let mut parameters = req.extra.clone();
        if !parameters.is_object()
            || parameters
                .as_object()
                .is_some_and(serde_json::Map::is_empty)
        {
            parameters = json!({ "size": "1024*1024", "n": 1 });
        }
        let body = json!({
            "model": req.model_id,
            "input": input,
            "parameters": parameters,
        });
        let url = format!("{}/services/aigc/text2image/image-synthesis", self.base_url);
        let resp = transport_client()
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .header("X-DashScope-Async", "enable")
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("提交 DashScope 图像任务失败: {e}"))?;
        let status = resp.status();
        let v: Value = resp
            .json()
            .await
            .map_err(|e| format!("解析 DashScope 提交响应失败: {e}"))?;
        v.pointer("/output/task_id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("DashScope 提交响应缺少 output.task_id（HTTP {status}）: {v}"))
    }

    async fn poll(&self, task_id: &str) -> Result<ModalityStatus, String> {
        let url = format!("{}/tasks/{task_id}", self.base_url);
        let resp = transport_client()
            .get(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .send()
            .await
            .map_err(|e| format!("查询 DashScope 任务状态失败: {e}"))?;
        let v: Value = resp
            .json()
            .await
            .map_err(|e| format!("解析 DashScope 任务响应失败: {e}"))?;
        let task_status = v
            .pointer("/output/task_status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match task_status {
            "SUCCEEDED" => {
                let urls = v
                    .pointer("/output/results")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|r| r.get("url").and_then(Value::as_str))
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                Ok(ModalityStatus::Succeeded { urls })
            }
            "FAILED" | "CANCELED" | "UNKNOWN" => {
                let error = v
                    .pointer("/output/message")
                    .and_then(Value::as_str)
                    .unwrap_or("未知错误")
                    .to_string();
                Ok(ModalityStatus::Failed { error })
            }
            _ => Ok(ModalityStatus::Pending),
        }
    }

    async fn cancel(&self, _task_id: &str) -> Result<(), String> {
        Err("DashScope 图像任务不支持取消".to_string())
    }
}

/// 智谱 cogvideox 文生视频异步任务 handler。
#[derive(Debug, Clone)]
pub struct ZhipuVideoHandler {
    base_url: String,
    api_key: String,
}

impl ZhipuVideoHandler {
    pub fn new(base_url: String, api_key: &str) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key: api_key.to_string(),
        }
    }

    async fn submit(&self, req: &ModalityRequest) -> Result<String, String> {
        let mut body = json!({ "model": req.model_id, "prompt": req.prompt });
        if let Some(img) = &req.image_url {
            body["image_url"] = json!(img);
        }
        if let Some(extra) = req.extra.as_object() {
            for (k, v) in extra {
                body[k.clone()] = v.clone();
            }
        }
        let url = format!("{}/videos/generations", self.base_url);
        let resp = transport_client()
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("提交智谱视频任务失败: {e}"))?;
        let status = resp.status();
        let v: Value = resp
            .json()
            .await
            .map_err(|e| format!("解析智谱提交响应失败: {e}"))?;
        v.get("id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("智谱提交响应缺少 id（HTTP {status}）: {v}"))
    }

    async fn poll(&self, task_id: &str) -> Result<ModalityStatus, String> {
        let url = format!("{}/videos/generations/{task_id}", self.base_url);
        let resp = transport_client()
            .get(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .send()
            .await
            .map_err(|e| format!("查询智谱任务状态失败: {e}"))?;
        let v: Value = resp
            .json()
            .await
            .map_err(|e| format!("解析智谱任务响应失败: {e}"))?;
        let task_status = v
            .get("task_status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match task_status {
            "SUCCESS" => {
                let urls = v
                    .get("video_result")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|r| r.get("url").and_then(Value::as_str))
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                Ok(ModalityStatus::Succeeded { urls })
            }
            "FAIL" => {
                let error = v
                    .get("msg")
                    .and_then(Value::as_str)
                    .unwrap_or("未知错误")
                    .to_string();
                Ok(ModalityStatus::Failed { error })
            }
            _ => Ok(ModalityStatus::Pending),
        }
    }

    async fn cancel(&self, _task_id: &str) -> Result<(), String> {
        Err("智谱视频任务不支持取消".to_string())
    }
}

/// OpenAI images 兼容路径 handler（openai 协议通用回退，同步接口）。
#[derive(Debug, Clone)]
pub struct OpenAiImagesHandler {
    base_url: String,
    api_key: Option<String>,
}

impl OpenAiImagesHandler {
    pub fn new(base_url: String, api_key: Option<String>) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
        }
    }

    async fn submit(&self, req: &ModalityRequest) -> Result<String, String> {
        let mut body = json!({ "model": req.model_id, "prompt": req.prompt, "n": 1 });
        if let Some(extra) = req.extra.as_object() {
            for (k, v) in extra {
                body[k.clone()] = v.clone();
            }
        }
        let url = format!("{}/images/generations", self.base_url);
        let mut request = transport_client().post(&url).json(&body);
        if let Some(key) = &self.api_key {
            request = request.header("Authorization", format!("Bearer {key}"));
        }
        let resp = request
            .send()
            .await
            .map_err(|e| format!("提交 OpenAI images 请求失败: {e}"))?;
        let status = resp.status();
        let v: Value = resp
            .json()
            .await
            .map_err(|e| format!("解析 OpenAI images 响应失败: {e}"))?;
        v.pointer("/data/0/url")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                v.pointer("/data/0/b64_json")
                    .and_then(Value::as_str)
                    .map(|b| format!("data:image/png;base64,{b}"))
            })
            .ok_or_else(|| format!("OpenAI images 响应缺少结果（HTTP {status}）: {v}"))
    }

    async fn poll(&self, task_id: &str) -> Result<ModalityStatus, String> {
        if task_id.starts_with("http") || task_id.starts_with("data:") {
            Ok(ModalityStatus::Succeeded {
                urls: vec![task_id.to_string()],
            })
        } else {
            Err("OpenAI images 为同步接口，无任务可轮询".to_string())
        }
    }

    async fn cancel(&self, _task_id: &str) -> Result<(), String> {
        Err("OpenAI images 为同步接口，不支持取消".to_string())
    }
}

#[cfg(test)]
#[path = "modality_handlers_tests.rs"]
mod tests;
