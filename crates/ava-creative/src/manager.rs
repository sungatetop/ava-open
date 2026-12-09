//! 创作任务管理：Provider 注册/加载、任务提交、后台轮询、结果下载。

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use base64::Engine;
use chrono::Local;
use sha2::{Digest, Sha256};
use tokio::time;

use crate::provider::CreativeProvider;
use crate::types::{
    CreativeDefaults, CreativeParams, CreativeProviderConfig, CreativeStatus, CreativeTask,
    CreativeTaskType,
};

/// 创作任务管理器。
pub struct CreativeManager {
    providers: RwLock<HashMap<String, Arc<dyn CreativeProvider>>>,
    tasks: Arc<RwLock<HashMap<String, CreativeTask>>>,
    /// 已保存的供应商配置（用于按需加载）。
    configs: RwLock<HashMap<String, CreativeProviderConfig>>,
    /// 任务类型默认配置（provider/model），供缺省时自动解析。
    defaults: RwLock<CreativeDefaults>,
    /// 生成资产输出目录。
    assets_dir: PathBuf,
}

impl CreativeManager {
    pub fn new(assets_dir: PathBuf) -> Self {
        Self {
            providers: RwLock::new(HashMap::new()),
            tasks: Arc::new(RwLock::new(HashMap::new())),
            configs: RwLock::new(HashMap::new()),
            defaults: RwLock::new(CreativeDefaults::new()),
            assets_dir,
        }
    }

    /// 注册（或更新）供应商配置，并立即构造 Provider 实例。
    pub fn upsert_config(&self, config: CreativeProviderConfig) {
        self.configs_write()
            .insert(config.id.clone(), config.clone());
        let provider = crate::providers::build_provider(&config);
        self.providers_write()
            .insert(config.id.clone(), provider);
    }

    pub fn remove_config(&self, id: &str) {
        self.configs_write().remove(id);
        self.providers_write().remove(id);
    }

    pub fn list_configs(&self) -> Vec<CreativeProviderConfig> {
        self.configs_read().values().cloned().collect()
    }

    pub fn get_config(&self, id: &str) -> Option<CreativeProviderConfig> {
        self.configs_read().get(id).cloned()
    }

    /// 读取任务类型默认配置映射。
    pub fn get_defaults(&self) -> CreativeDefaults {
        self.defaults_read().clone()
    }

    /// 整体覆盖任务类型默认配置（内存态，由上层持久化）。
    pub fn set_defaults(&self, defaults: CreativeDefaults) {
        *self.defaults_write() = defaults;
    }

    fn get_provider(&self, id: &str) -> Result<Arc<dyn CreativeProvider>, String> {
        self.providers
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .cloned()
            .ok_or_else(|| format!("Creative provider {id} not registered"))
    }

    /// 写锁 tasks；锁中毒时以空映射兜底（避免 unwrap panic，行为等价于空态）。
    fn tasks_write(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<String, CreativeTask>> {
        self.tasks.write().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 读锁 tasks；锁中毒时以空映射兜底。
    fn tasks_read(&self) -> std::sync::RwLockReadGuard<'_, HashMap<String, CreativeTask>> {
        self.tasks.read().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 写锁 configs；锁中毒时以空映射兜底。
    fn configs_write(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<String, CreativeProviderConfig>> {
        self.configs.write().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 读锁 configs；锁中毒时以空映射兜底。
    fn configs_read(&self) -> std::sync::RwLockReadGuard<'_, HashMap<String, CreativeProviderConfig>> {
        self.configs.read().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 写锁 providers；锁中毒时以空映射兜底。
    fn providers_write(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<String, Arc<dyn CreativeProvider>>> {
        self.providers.write().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 写锁 defaults；锁中毒时以默认值兜底。
    fn defaults_write(&self) -> std::sync::RwLockWriteGuard<'_, CreativeDefaults> {
        self.defaults.write().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 读锁 defaults；锁中毒时以默认值兜底。
    fn defaults_read(&self) -> std::sync::RwLockReadGuard<'_, CreativeDefaults> {
        self.defaults.read().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 提交创作任务（使用全局 assets_dir）。
    pub async fn submit_task(
        &self,
        provider_name: &str,
        task_type: CreativeTaskType,
        params: CreativeParams,
    ) -> Result<String, String> {
        self.submit_task_with_assets_dir(provider_name, task_type, params, None)
            .await
    }

    /// 提交创作任务，并可指定自定义的生成资产保存目录。
    ///
    /// - `assets_dir_override`：若为 `Some`，下载生成结果时写入该目录；
    ///   若为 `None`，回退到 `CreativeManager` 构造时传入的全局 `assets_dir`。
    pub async fn submit_task_with_assets_dir(
        &self,
        provider_name: &str,
        task_type: CreativeTaskType,
        params: CreativeParams,
        assets_dir_override: Option<PathBuf>,
    ) -> Result<String, String> {
        let provider = self.get_provider(provider_name)?;
        let task_id = provider
            .submit_task(task_type, params.clone())
            .await?;

        let task = CreativeTask {
            id: task_id.clone(),
            provider: provider_name.to_string(),
            model: params
                .model
                .clone()
                .unwrap_or_else(|| "default".to_string()),
            task_type,
            status: CreativeStatus::Pending,
            progress: 0.0,
            result_url: None,
            result_text: None,
            local_path: None,
            prompt: params.prompt.clone(),
        };
        self.tasks_write().insert(task_id.clone(), task);

        // 优先使用调用方指定的 assets_dir，否则回退到全局配置。
        let effective_assets_dir = assets_dir_override.unwrap_or_else(|| self.assets_dir.clone());

        let is_immediate_result = task_id.starts_with("http") || task_id.starts_with("data:");
        if !is_immediate_result {
            let task_id_clone = task_id.clone();
            let provider_clone = Arc::clone(&provider);
            let tasks_clone = Arc::clone(&self.tasks);
            let assets_dir = effective_assets_dir;
            tokio::spawn(async move {
                Self::poll_task(task_id_clone, provider_clone, tasks_clone, assets_dir).await;
            });
        } else {
            let mut tasks = self.tasks_write();
            if let Some(t) = tasks.get_mut(&task_id) {
                t.status = CreativeStatus::Completed;
                t.progress = 100.0;
                t.result_url = Some(task_id.clone());
                let result_url = task_id.clone();
                let task_id_final = task_id.clone();
                let tasks_final = Arc::clone(&self.tasks);
                let assets_dir = effective_assets_dir;
                let prompt = t.prompt.clone();
                let model = t.model.clone();
                let allow_private = provider.allows_private_download();
                tokio::spawn(async move {
                    match Self::download_file(&result_url, &prompt, &model, &assets_dir, allow_private)
                        .await
                    {
                        Ok(local_path) => {
                            let mut tasks = tasks_final.write().unwrap_or_else(std::sync::PoisonError::into_inner);
                            if let Some(t) = tasks.get_mut(&task_id_final) {
                                t.local_path = Some(local_path);
                            }
                        }
                        Err(e) => {
                            tracing::warn!("[CreativeManager] Download failed for task {}: {}", task_id_final, e);
                            let mut tasks = tasks_final.write().unwrap_or_else(std::sync::PoisonError::into_inner);
                            if let Some(t) = tasks.get_mut(&task_id_final) {
                                t.status = CreativeStatus::Failed {
                                    failed: format!("Download failed: {e}"),
                                };
                            }
                        }
                    }
                });
            }
        }
        Ok(task_id)
    }

    async fn poll_task(
        task_id: String,
        provider: Arc<dyn CreativeProvider>,
        tasks: Arc<RwLock<HashMap<String, CreativeTask>>>,
        assets_dir: PathBuf,
    ) {
        let mut interval = time::interval(Duration::from_secs(3));
        let mut retry_count = 0;
        const MAX_RETRIES: u32 = 100;
        loop {
            interval.tick().await;
            match provider.check_status(&task_id).await {
                Ok(status_update) => {
                    let mut tasks_lock = tasks.write().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(task) = tasks_lock.get_mut(&task_id) {
                        task.status = status_update.status.clone();
                        task.progress = status_update.progress;
                        task.result_url = status_update.result_url.clone();
                        match status_update.status {
                            CreativeStatus::Completed => {
                                if let Some(url) = status_update.result_url {
                                    let prompt = task.prompt.clone();
                                    let model = task.model.clone();
                                    let task_id_clone = task_id.clone();
                                    let tasks_clone = Arc::clone(&tasks);
                                    let assets = assets_dir.clone();
                                    let allow_private = provider.allows_private_download();
                                    tokio::spawn(async move {
                                        match Self::download_file(&url, &prompt, &model, &assets, allow_private)
                                            .await
                                        {
                                            Ok(local_path) => {
                                                let mut t = tasks_clone.write().unwrap_or_else(std::sync::PoisonError::into_inner);
                                                if let Some(t) = t.get_mut(&task_id_clone) {
                                                    t.local_path = Some(local_path);
                                                }
                                            }
                                            Err(e) => {
                                                tracing::warn!("[CreativeManager] Download failed for task {}: {}", task_id_clone, e);
                                                let mut t = tasks_clone.write().unwrap_or_else(std::sync::PoisonError::into_inner);
                                                if let Some(t) = t.get_mut(&task_id_clone) {
                                                    t.status = CreativeStatus::Failed {
                                                        failed: format!("Download failed: {e}"),
                                                    };
                                                }
                                            }
                                        }
                                    });
                                }
                                break;
                            }
                            CreativeStatus::Failed { .. } => break,
                            _ => {}
                        }
                    } else {
                        break;
                    }
                }
                Err(e) => {
                    tracing::warn!("[CreativeManager] Error polling task {}: {}", task_id, e);
                    retry_count += 1;
                    if retry_count >= MAX_RETRIES {
                        let mut t = tasks.write().unwrap_or_else(std::sync::PoisonError::into_inner);
                        if let Some(task) = t.get_mut(&task_id) {
                            task.status = CreativeStatus::Failed {
                                failed: format!("Polling failed: {e}"),
                            };
                        }
                        break;
                    }
                }
            }
        }
    }

    async fn download_file(
        url: &str,
        prompt: &str,
        model: &str,
        assets_dir: &PathBuf,
        allow_private: bool,
    ) -> Result<String, String> {
        let bytes: Vec<u8>;
        let mut ext: String = String::new();
        if url.starts_with("data:") {
            let comma_pos = url
                .find(',')
                .ok_or_else(|| "Invalid data URI: no comma separator".to_string())?;
            let header = &url[..comma_pos];
            let data_part = &url[comma_pos + 1..];
            let mime_type = header.strip_prefix("data:").unwrap_or("");
            ext = if mime_type.contains("image/jpeg") || mime_type.contains("image/jpg") {
                "jpg".to_string()
            } else if mime_type.contains("image/png") {
                "png".to_string()
            } else if mime_type.contains("image/webp") {
                "webp".to_string()
            } else if mime_type.contains("video/mp4") {
                "mp4".to_string()
            } else if mime_type.contains("audio/") {
                "mp3".to_string()
            } else {
                "png".to_string()
            };
            bytes = base64::engine::general_purpose::STANDARD
                .decode(data_part)
                .map_err(|e| format!("Failed to decode data URI: {e}"))?;
        } else {
            validate_download_url(url, allow_private).await?;
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .build()
                .map_err(|e| e.to_string())?;
            let response = client.get(url).send().await.map_err(|e| e.to_string())?;
            if !response.status().is_success() {
                let status = response.status();
                let error_text = response
                    .text()
                    .await
                    .unwrap_or_else(|_| "Unknown error".to_string());
                return Err(format!("Download failed ({status}): {error_text}"));
            }
            if let Some(content_type) = response.headers().get(reqwest::header::CONTENT_TYPE) {
                if let Ok(ct) = content_type.to_str() {
                    let ct_lower = ct.to_lowercase();
                    if ct_lower.contains("image/jpeg") || ct_lower.contains("image/jpg") {
                        ext = "jpg".to_string();
                    } else if ct_lower.contains("image/png") {
                        ext = "png".to_string();
                    } else if ct_lower.contains("image/webp") {
                        ext = "webp".to_string();
                    } else if ct_lower.contains("video/mp4") {
                        ext = "mp4".to_string();
                    } else if ct_lower.contains("audio/mpeg") || ct_lower.contains("audio/mp3") {
                        ext = "mp3".to_string();
                    }
                }
            }
            if ext.is_empty() {
                ext = if url.to_lowercase().contains(".mp4") {
                    "mp4".to_string()
                } else if url.to_lowercase().contains(".webp") {
                    "webp".to_string()
                } else if url.to_lowercase().contains(".jpg") || url.to_lowercase().contains(".jpeg")
                {
                    "jpg".to_string()
                } else {
                    "png".to_string()
                };
            }
            bytes = response.bytes().await.map_err(|e| e.to_string())?.to_vec();
        }

        fs::create_dir_all(assets_dir).map_err(|e| e.to_string())?;
        let timestamp = Local::now().format("%Y%m%d_%H%M%S").to_string();
        let mut hasher = Sha256::new();
        hasher.update(prompt);
        let prompt_hash = format!("{:x}", hasher.finalize());
        // model 可能是 "{provider}:{model}" 完整 id；清洗 Windows 非法文件名字符
        // （冒号在 NTFS 上会写入备用数据流，产生 0 字节主文件）。
        let safe_model: String = model
            .chars()
            .map(|c| {
                if matches!(
                    c,
                    '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
                ) {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        let filename = format!("{timestamp}_{safe_model}_{prompt_hash:.8}.{ext}");
        let dest_path = assets_dir.join(&filename);
        fs::write(&dest_path, bytes).map_err(|e| e.to_string())?;
        Ok(dest_path.to_string_lossy().to_string().replace("\\", "/"))
    }

    pub fn get_task(&self, task_id: &str) -> Option<CreativeTask> {
        self.tasks_read().get(task_id).cloned()
    }

    /// 创建一条文本处理任务记录（Pending）。
    ///
    /// text_process 为纯文本 LLM 操作，不依赖第三方生成 provider，因此不走
    /// [`Self::submit_task`]；由上层（ava-server）负责 LLM 调用，本方法仅用于
    /// 创建任务记录并返回 task_id。
    pub fn create_text_process_task(
        &self,
        task_id: String,
        params: &CreativeParams,
        model: &str,
    ) -> Result<String, String> {
        let is_new = {
            let mut tasks = self.tasks_write();
            let task = CreativeTask {
                id: task_id.clone(),
                provider: "llm".to_string(),
                model: if model.is_empty() { "default".to_string() } else { model.to_string() },
                task_type: CreativeTaskType::TextProcess,
                status: CreativeStatus::Pending,
                progress: 0.0,
                result_url: None,
                result_text: None,
                local_path: None,
                prompt: params.prompt.clone(),
            };
            let existed = tasks.contains_key(&task_id);
            tasks.insert(task_id.clone(), task);
            !existed
        };
        if is_new {
            Ok(task_id)
        } else {
            Err(format!("task {task_id} already exists"))
        }
    }

    /// 将文本处理任务标记为完成并写入结果文本。
    pub fn complete_text_process_task(&self, task_id: &str, result_text: String) {
        let mut tasks = self.tasks_write();
        if let Some(t) = tasks.get_mut(task_id) {
            t.status = CreativeStatus::Completed;
            t.progress = 100.0;
            t.result_text = Some(result_text);
        }
    }

    /// 将文本处理任务标记为失败。
    pub fn fail_text_process_task(&self, task_id: &str, error: String) {
        let mut tasks = self.tasks_write();
        if let Some(t) = tasks.get_mut(task_id) {
            t.status = CreativeStatus::Failed { failed: error };
        }
    }

    pub fn list_tasks(&self) -> Vec<CreativeTask> {
        self.tasks_read().values().cloned().collect()
    }
}

/// 校验下载 URL，防止 SSRF：仅允许 http/https，拒绝 `file://`、内网/环回/链路本地地址。
/// `allow_private` 供自建服务的供应商放行内网地址——
/// 其结果 URL 天然指向用户显式配置的内网端点。
async fn validate_download_url(url: &str, allow_private: bool) -> Result<(), String> {
    let parsed = url::Url::parse(url).map_err(|e| format!("Invalid URL: {e}"))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => return Err(format!("Unsupported URL scheme: {other}")),
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "URL missing host".to_string())?;
    if allow_private {
        return Ok(());
    }
    // 解析并校验所有解析出的地址，任一命中受限网段即拒绝。
    let addrs: Vec<std::net::IpAddr> = tokio::net::lookup_host((host, parsed.port().unwrap_or(80)))
        .await
        .map_err(|e| format!("DNS resolution failed: {e}"))?
        .map(|sa| sa.ip())
        .collect();
    if addrs.is_empty() {
        return Err("URL did not resolve to any address".to_string());
    }
    for ip in &addrs {
        if is_restricted_ip(*ip) {
            return Err(format!("Blocked URL: resolved to restricted address {ip}"));
        }
    }
    Ok(())
}

/// 是否命中受限网段（环回、私网、链路本地、文档/测试网段、CGNAT、广播）。
fn is_restricted_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0xC0) == 0x40) // 100.64.0.0/10 CGNAT
        }
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_unique_local()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00 == 0xfc00) // fc00::/7
        }
    }
}
