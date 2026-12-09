//! 本地模型存储：下载 / 校验 / 状态 / 删除（design §4.4）。
//!
//! 下载逻辑移植 ocw-stt（openworker/stt）并扩展为多模型目录：
//! 按条目逐文件 `.part` 中转、SHA256 校验、原子 rename、`.verified` 标记，
//! 进度按条目全部文件之和跨文件累计上报、可取消；同一模型同时仅允许一个下载
//! 任务（CAS 占位），失败/取消**永不**覆盖已验证文件（重新下载逐文件跳过修复）。
//! 下载源自动降级：按候选源列表逐文件重试（官方 HF → 镜像），成功源跨文件缓存；
//! 失败原因记录在 [`ModelStore::last_error`]（终态随 status 端点透出，前端提示）。

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use crate::stt::catalog::{self, LocalModelEntry, ModelFile, ModelSource};
use crate::stt::SttError;

/// 校验通过后写在模型旁的标记文件后缀（`ggml-base.verified`）。
const VERIFIED_MARKER_EXT: &str = "verified";
/// 下载中转文件后缀（`ggml-base.part`）。
const PART_EXT: &str = "part";
/// 进度上报步长：每累计 512KB 上报一次（对齐 ocw-stt）。
const PROGRESS_STEP: u64 = 512 * 1024;

/// 下载进度快照。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownloadProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
}

/// 模型安装状态机：`NotInstalled → Downloading(progress) → Installed(verified)`，
/// `delete` 回到 `NotInstalled`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelStatus {
    NotInstalled,
    Downloading {
        downloaded_bytes: u64,
        total_bytes: u64,
    },
    Installed {
        verified: bool,
    },
}

struct DownloadState {
    token: CancellationToken,
    downloaded_bytes: AtomicU64,
}

struct InFlightGuard<'a> {
    model_id: &'a str,
    in_flight: &'a Mutex<HashMap<String, Arc<DownloadState>>>,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.in_flight.lock() {
            guard.remove(self.model_id);
        }
    }
}

/// 本地模型存储。`model_dir` 由调用方注入（约定 `<AVA_HOME>/stt/models`）。
pub struct ModelStore {
    model_dir: PathBuf,
    http: reqwest::Client,
    in_flight: Mutex<HashMap<String, Arc<DownloadState>>>,
    /// 最近一次下载失败原因（model_id → 错误消息；成功启动新下载时清除）。
    last_errors: Mutex<HashMap<String, String>>,
    /// 最近一次下载成功的源（跨文件/跨任务缓存，避免每次请求重复探测失败源）。
    working_source: Mutex<Option<String>>,
}

impl ModelStore {
    /// 创建存储。HTTP 客户端构建失败（TLS 后端初始化问题）经 [`SttError::Network`] 上抛。
    pub fn new(model_dir: impl Into<PathBuf>) -> Result<Self, SttError> {
        let http = reqwest::Client::builder()
            // 连接超时取较短值：官方源不可达时快速失败以切换镜像源。
            .connect_timeout(std::time::Duration::from_secs(10))
            .build()
            .map_err(|e| SttError::Network(format!("http client build failed: {e}")))?;
        Ok(Self {
            model_dir: model_dir.into(),
            http,
            in_flight: Mutex::new(HashMap::new()),
            last_errors: Mutex::new(HashMap::new()),
            working_source: Mutex::new(None),
        })
    }

    /// 记录模型下载失败原因（幂等覆盖）。
    pub fn set_last_error(&self, model_id: &str, message: String) {
        if let Ok(mut guard) = self.last_errors.lock() {
            guard.insert(model_id.to_owned(), message);
        }
    }

    /// 清除失败原因（新下载任务启动时调用）。
    pub fn clear_last_error(&self, model_id: &str) {
        if let Ok(mut guard) = self.last_errors.lock() {
            guard.remove(model_id);
        }
    }

    /// 最近一次下载失败原因（无记录时为 `None`）。
    pub fn last_error(&self, model_id: &str) -> Option<String> {
        self.last_errors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(model_id)
            .cloned()
    }

    /// 候选源排序：`base_url` 与最近成功源一致的排首位，其余保持声明顺序。
    /// 缓存按 `base_url` 命中（各文件仓库路径可能不同，但同源的 base_url 相同）。
    fn ordered_sources(&self, sources: &[ModelSource]) -> Vec<ModelSource> {
        let working = self
            .working_source
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let mut ordered: Vec<ModelSource> = sources
            .iter()
            .filter(|s| working.as_deref() == Some(s.base_url))
            .copied()
            .collect();
        for source in sources {
            if !ordered.contains(source) {
                ordered.push(*source);
            }
        }
        ordered
    }

    fn model_path(&self, file: &str) -> PathBuf {
        self.model_dir.join(file)
    }

    fn part_path(&self, file: &str) -> PathBuf {
        self.model_dir.join(format!("{file}.{PART_EXT}"))
    }

    fn marker_path(&self, file: &str) -> PathBuf {
        self.model_dir.join(format!("{file}.{VERIFIED_MARKER_EXT}"))
    }

    /// 查询模型当前状态。
    pub fn status(&self, model_id: &str) -> Result<ModelStatus, SttError> {
        let entry =
            catalog::find(model_id).ok_or_else(|| SttError::UnknownModel(model_id.to_owned()))?;
        self.status_with(entry)
    }

    /// [`Self::status`] 的可注入变体（供测试与后续扩展）。
    ///
    /// 聚合口径：已在下载中（无论是否已有字节落盘）报告 `Downloading`（总量为
    /// 条目全部文件之和，进度跨文件累计）；全部文件均有匹配标记 →
    /// `Installed { verified: true }`；存在任一模型文件但标记不齐 →
    /// `Installed { verified: false }`（重新下载修复，已验证文件逐个跳过）。
    pub fn status_with(&self, entry: &LocalModelEntry) -> Result<ModelStatus, SttError> {
        if let Ok(in_flight) = self.in_flight.lock() {
            if let Some(state) = in_flight.get(entry.id) {
                return Ok(ModelStatus::Downloading {
                    downloaded_bytes: state.downloaded_bytes.load(Ordering::SeqCst),
                    total_bytes: entry.total_bytes(),
                });
            }
        }
        if entry.files.iter().all(|file| self.file_verified(file)) {
            return Ok(ModelStatus::Installed { verified: true });
        }
        if entry
            .files
            .iter()
            .any(|file| self.model_path(file.file).is_file())
        {
            return Ok(ModelStatus::Installed { verified: false });
        }
        Ok(ModelStatus::NotInstalled)
    }

    /// 文件是否已有匹配的 `.verified` 标记。
    fn file_verified(&self, file: &ModelFile) -> bool {
        model_verification_marker_matches(
            &self.model_path(file.file),
            &self.marker_path(file.file),
            file.bytes,
            file.sha256,
        )
    }

    /// 条目内已验证文件的字节数合计（修复下载时的进度续算口径）。
    fn verified_bytes(&self, entry: &LocalModelEntry) -> u64 {
        entry
            .files
            .iter()
            .filter(|file| self.file_verified(file))
            .map(|file| file.bytes)
            .sum()
    }

    /// 按目录条目下载模型（`download` 的可注入变体，供测试与后续扩展）。
    ///
    /// 幂等：条目全部文件均已验证时直接返回 `Ok`；已验证文件逐个跳过（修复
    /// 语义，进度按已完成字节续算）。进度经 `on_progress` 上报（总量为条目全部
    /// 文件之和，跨文件累计）；取消经 [`Self::cancel`] 触发，已完成文件保留。
    /// 下载源取自各文件在目录中的声明（按声明序降级，成功源跨文件缓存）。
    pub async fn download_with(
        &self,
        entry: &LocalModelEntry,
        mut on_progress: impl FnMut(DownloadProgress) + Send,
    ) -> Result<(), SttError> {
        if matches!(
            self.status_with(entry)?,
            ModelStatus::Installed { verified: true }
        ) {
            return Ok(());
        }
        let state = Arc::new(DownloadState {
            token: CancellationToken::new(),
            downloaded_bytes: AtomicU64::new(0),
        });
        if let Ok(mut in_flight) = self.in_flight.lock() {
            if in_flight.contains_key(entry.id) {
                return Err(SttError::AlreadyDownloading(entry.id.to_owned()));
            }
            in_flight.insert(entry.id.to_owned(), state.clone());
        }
        let _guard = InFlightGuard {
            model_id: entry.id,
            in_flight: &self.in_flight,
        };

        tokio::fs::create_dir_all(&self.model_dir).await?;
        let total = entry.total_bytes();
        let mut done = self.verified_bytes(entry);
        state.downloaded_bytes.store(done, Ordering::SeqCst);
        on_progress(DownloadProgress {
            downloaded_bytes: done,
            total_bytes: total,
        });

        for file in entry.files {
            if self.file_verified(file) {
                continue;
            }
            self.download_one_file(file, &self.ordered_sources(file.sources), &state, total, &mut done, &mut on_progress)
                .await?;
        }
        on_progress(DownloadProgress {
            downloaded_bytes: total,
            total_bytes: total,
        });
        Ok(())
    }

    /// 下载单个模型文件：按候选源顺序尝试（取消立即传播）。全部源失败时：
    /// 均为鉴权失败保留 [`SttError::Auth`]，否则聚合各源原因返回
    /// [`SttError::Network`]。成功后缓存该源（后续文件优先）。
    /// `done`/`total_bytes` 为跨文件聚合进度口径；校验失败保留 `.part` 便于
    /// 诊断，已验证模型文件永不覆盖。
    async fn download_one_file(
        &self,
        file: &ModelFile,
        sources: &[ModelSource],
        state: &DownloadState,
        total_bytes: u64,
        done: &mut u64,
        on_progress: &mut impl FnMut(DownloadProgress),
    ) -> Result<(), SttError> {
        let mut failures: Vec<(String, SttError)> = Vec::new();
        for source in sources {
            match self
                .download_from_source(file, source, state, total_bytes, done, on_progress)
                .await
            {
                Ok(()) => {
                    if let Ok(mut guard) = self.working_source.lock() {
                        *guard = Some(source.base_url.to_owned());
                    }
                    return Ok(());
                }
                // 取消不降级重试，直接上抛。
                Err(SttError::Cancelled) => return Err(SttError::Cancelled),
                Err(e) => failures.push((source.download_url(file.file), e)),
            }
        }
        let all_auth = failures.iter().all(|(_, e)| matches!(e, SttError::Auth(_)));
        Err(match (failures.is_empty(), all_auth) {
            (true, _) => SttError::Network("no download source configured".to_owned()),
            // 全部源都拒绝鉴权：保留 Auth 语义（配置问题而非网络问题）。
            (false, true) => failures.remove(0).1,
            (false, false) => SttError::Network(format!(
                "all download sources failed — {}",
                failures
                    .iter()
                    .map(|(source, e)| format!("{source}: {e}"))
                    .collect::<Vec<_>>()
                    .join("; ")
            )),
        })
    }

    /// 从单一源下载一个模型文件：`.part` 中转 → SHA256 校验 → 原子 rename →
    /// `.verified` 标记。
    async fn download_from_source(
        &self,
        file: &ModelFile,
        source: &ModelSource,
        state: &DownloadState,
        total_bytes: u64,
        done: &mut u64,
        on_progress: &mut impl FnMut(DownloadProgress),
    ) -> Result<(), SttError> {
        let part_path = self.part_path(file.file);
        let url = source.download_url(file.file);
        let response = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| SttError::Network(format!("model download request failed: {e}")))?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(SttError::Auth(format!("model download returned {status}")));
        }
        if !status.is_success() {
            return Err(SttError::Network(format!(
                "model download returned HTTP {status}"
            )));
        }

        let mut dest = tokio::fs::File::create(&part_path).await?;
        let mut downloaded = *done;
        let mut last_reported = *done;
        let mut response = response;
        loop {
            if state.token.is_cancelled() {
                drop(dest);
                let _ = tokio::fs::remove_file(&part_path).await;
                return Err(SttError::Cancelled);
            }
            let Some(chunk) = response
                .chunk()
                .await
                .map_err(|e| SttError::Network(format!("model download stream failed: {e}")))?
            else {
                break;
            };
            dest.write_all(&chunk).await?;
            downloaded += chunk.len() as u64;
            state.downloaded_bytes.store(downloaded, Ordering::SeqCst);
            if downloaded.saturating_sub(last_reported) >= PROGRESS_STEP {
                last_reported = downloaded;
                on_progress(DownloadProgress {
                    downloaded_bytes: downloaded,
                    total_bytes,
                });
            }
        }
        dest.flush().await?;
        drop(dest);

        verify_model_file(&part_path, file.bytes, file.sha256).map_err(|e| {
            SttError::Network(format!(
                "downloaded model file {} failed verification: {e}",
                file.file
            ))
        })?;
        let model_path = self.model_path(file.file);
        if model_path.exists() {
            tokio::fs::remove_file(&model_path).await?;
        }
        tokio::fs::rename(&part_path, &model_path).await?;
        write_verification_marker(&model_path, &self.marker_path(file.file), file.sha256).await?;
        *done = downloaded;
        Ok(())
    }

    /// 从内置目录解析条目并下载（源取自目录声明：ModelScope → HF → hf-mirror
    /// 按序自动降级，无需调用方指定）。
    pub async fn download(
        &self,
        model_id: &str,
        on_progress: impl FnMut(DownloadProgress) + Send,
    ) -> Result<(), SttError> {
        let entry =
            catalog::find(model_id).ok_or_else(|| SttError::UnknownModel(model_id.to_owned()))?;
        self.download_with(entry, on_progress).await
    }

    /// 取消进行中的下载（无任务时为空操作）。
    pub fn cancel(&self, model_id: &str) {
        if let Ok(in_flight) = self.in_flight.lock() {
            if let Some(state) = in_flight.get(model_id) {
                state.token.cancel();
            }
        }
    }

    /// 删除模型（含取消在途下载），回到 `NotInstalled`。
    pub async fn delete(&self, model_id: &str) -> Result<(), SttError> {
        let entry =
            catalog::find(model_id).ok_or_else(|| SttError::UnknownModel(model_id.to_owned()))?;
        self.delete_with(entry).await
    }

    /// [`Self::delete`] 的可注入变体（供测试与后续扩展）。
    ///
    /// 删除条目全部文件的模型/`.part`/标记；warm 转写器缓存的失效由 server 层
    /// 接线（model_store 不感知转写器）。
    pub async fn delete_with(&self, entry: &LocalModelEntry) -> Result<(), SttError> {
        self.cancel(entry.id);
        for file in entry.files {
            for path in [
                self.model_path(file.file),
                self.part_path(file.file),
                self.marker_path(file.file),
            ] {
                if tokio::fs::try_exists(&path).await.unwrap_or(false) {
                    tokio::fs::remove_file(&path).await?;
                }
            }
        }
        Ok(())
    }
}

/// 校验文件字节数与 SHA256（流式 128KB 缓冲，移植 ocw-stt）。
fn verify_model_file(path: &Path, expected_bytes: u64, expected_sha256: &str) -> Result<(), String> {
    let metadata = std::fs::metadata(path).map_err(|e| format!("cannot stat model file: {e}"))?;
    if metadata.len() != expected_bytes {
        return Err(format!(
            "model file is incomplete ({} of {expected_bytes} bytes)",
            metadata.len()
        ));
    }
    let mut file = std::fs::File::open(path).map_err(|e| format!("cannot open model file: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 128 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(|e| format!("cannot read model file: {e}"))?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    let actual = format!("{:x}", hasher.finalize());
    if actual != expected_sha256 {
        return Err("model file failed its sha256 checksum".to_owned());
    }
    Ok(())
}

fn model_modified_millis(path: &Path) -> Option<u128> {
    std::fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_millis())
}

async fn write_verification_marker(
    model_path: &Path,
    marker_path: &Path,
    sha256: &str,
) -> Result<(), SttError> {
    let modified = model_modified_millis(model_path)
        .ok_or_else(|| SttError::Io(std::io::Error::other("cannot read model mtime")))?;
    tokio::fs::write(marker_path, format!("{sha256}\n{modified}\n")).await?;
    Ok(())
}

fn model_verification_marker_matches(
    model_path: &Path,
    marker_path: &Path,
    expected_bytes: u64,
    expected_sha256: &str,
) -> bool {
    let Ok(metadata) = std::fs::metadata(model_path) else {
        return false;
    };
    if metadata.len() != expected_bytes {
        return false;
    }
    let Ok(marker) = std::fs::read_to_string(marker_path) else {
        return false;
    };
    let mut lines = marker.lines();
    let hash_matches = lines.next() == Some(expected_sha256);
    let marker_modified = lines.next().and_then(|value| value.parse::<u128>().ok());
    hash_matches && marker_modified == model_modified_millis(model_path)
}

#[cfg(test)]
#[path = "model_store_tests.rs"]
mod tests;
