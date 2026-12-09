//! 整段转写公共抽象：转写器 trait 与模型上下文 warm 缓存。
//!
//! 本地实现为 [`crate::stt::sense_voice::LocalSenseVoice`]（sherpa-onnx），
//! 云端实现为 `Transcriptions` / `DashChat`。

use std::sync::{Arc, Mutex};

use crate::stt::{SttError, TranscribeAudio, TranscribeOptions};

/// 整段转写抽象：WAV → 文本。实现方：`LocalSenseVoice`（本地）/
/// `Transcriptions`、`DashChat`（云端适配器）。
pub trait Transcriber: Send + Sync {
    fn transcribe(
        &self,
        audio: &TranscribeAudio,
        options: &TranscribeOptions,
    ) -> impl std::future::Future<Output = Result<String, SttError>> + Send;
}

/// 模型上下文 warm 缓存：首次使用时惰性构建并跨请求复用，构建失败不缓存。
/// 构建期间持锁串行化并发请求（听写场景无吞吐压力），避免重复加载模型。
pub(crate) struct WarmCache<T> {
    /// `None` = 尚未构建或已失效。
    value: Mutex<Option<Arc<T>>>,
}

impl<T> WarmCache<T> {
    pub(crate) fn new() -> Self {
        Self { value: Mutex::new(None) }
    }

    /// 当前缓存值（未构建/已失效时为 `None`）；供调用方判断缓存是否仍匹配请求。
    pub(crate) fn cached(&self) -> Option<Arc<T>> {
        self.value
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(Arc::clone)
    }

    /// 命中缓存直接返回；未命中调用 `init` 构建并缓存（构建失败不缓存，下次重试）。
    pub(crate) fn get_or_init<E>(
        &self,
        init: impl FnOnce() -> Result<Arc<T>, E>,
    ) -> Result<Arc<T>, E> {
        let mut guard = self
            .value
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(value) = guard.as_ref() {
            return Ok(Arc::clone(value));
        }
        let value = init()?;
        *guard = Some(Arc::clone(&value));
        Ok(value)
    }

    /// 失效缓存（空缓存时为空操作）；下次 [`Self::get_or_init`] 重新构建。
    pub(crate) fn invalidate(&self) {
        *self
            .value
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

#[cfg(test)]
#[path = "transcribe_tests.rs"]
mod tests;
