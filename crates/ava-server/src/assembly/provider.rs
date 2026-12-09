//! Provider 解析：模型标识 → Provider 实例 + 能力（assembly 子模块）。
//!
//! 复用 [`ProviderRouter::resolve_arc`]（三级回退：`provider:` 前缀 → models
//! 白名单 → 默认第一个注册），覆盖语义对齐 `sessions/runtime.rs
//! apply_model_override`：`Some(model)` 按覆盖解析，`None` 用会话默认模型。
//! Router 是纯 ava-providers 域对象，原样复用而非重写。

use std::sync::{Arc, Mutex};

use ava_harness::stream::LlmStream;
use ava_providers::capabilities::ModelCapabilities;
use ava_providers::Provider;

use crate::providers::router::ProviderRouter;
use crate::utils::bare_model;

/// 一次装配的 provider 解析产物。
pub struct ResolvedProvider {
    /// 解析出的 Provider 实例（LlmStream 与视觉工具共用同一实例）。
    pub provider: Arc<dyn Provider>,
    /// 解析命中的 provider 名（窗口契约 request_context 登记来源；回退命中
    /// 默认 provider 时即其名）。
    pub provider_name: String,
    /// 剥掉 `provider:` 前缀的裸模型名（进 `LoopConfig.model`）。
    pub bare_model: String,
    /// 裸模型是否具备视觉能力（工具面门控：AnalyzeImage / ViewImage，
    /// 对齐 sessions/registry.rs build_registry L301-308）。
    pub vision: bool,
    /// 模型管理配置的能力（含思考模式/强度）；无模型条目时为 `None`。
    pub capabilities: Option<ModelCapabilities>,
}

impl std::fmt::Debug for ResolvedProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedProvider")
            .field("provider_name", &self.provider_name)
            .field("provider_kind", &self.provider.kind())
            .field("bare_model", &self.bare_model)
            .field("vision", &self.vision)
            .field("capabilities", &self.capabilities)
            .finish()
    }
}

/// 解析模型 → Provider 实例。
///
/// `partition_key` 为请求分区键（`ProviderRouter::partition_key` 产物；
/// `None` = 后台任务沿用现索引）。索引停在旧分区（启动期活跃身份 ≠ 请求
/// 身份）时先经 [`ProviderRouter::ensure_index_for`] 懒重建再解析。
pub fn resolve(
    router: &Mutex<ProviderRouter>,
    partition_key: Option<&str>,
    default_model: &str,
    model: Option<&str>,
) -> Result<ResolvedProvider, String> {
    let requested = model.unwrap_or(default_model);
    let (provider, provider_name, capabilities) = {
        let mut router = router
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        router.ensure_index_for(partition_key);
        let provider = router
            .resolve_arc_checked(requested)
            .map_err(|e| format!("无法解析模型对应的 Provider: {e}"))?;
        let provider_name = router
            .resolve_name(requested)
            .unwrap_or_else(|| "unknown".to_string());
        (
            provider,
            provider_name,
            router.model_capabilities(bare_model(requested)),
        )
    };
    let bare = bare_model(requested).to_string();
    // 能力单源（P2-c-2）：vision 取路由 effective 视图（显式条目 > 静态
    // 启发式），与能力查询路径判定一致；无条目时回退 provider 静态推断。
    let vision = capabilities
        .as_ref()
        .map(|c| c.vision)
        .unwrap_or_else(|| provider.capabilities(&bare).vision);
    Ok(ResolvedProvider {
        provider,
        provider_name,
        bare_model: bare,
        vision,
        capabilities,
    })
}

/// 由解析产物构造 harness 的 LLM 流式端口。
pub fn llm_stream(resolved: &ResolvedProvider) -> Arc<dyn LlmStream> {
    Arc::new(ava_harness::ProviderLlmStream::new(Arc::clone(
        &resolved.provider,
    )))
}

#[cfg(test)]
#[path = "provider_tests.rs"]
mod tests;
