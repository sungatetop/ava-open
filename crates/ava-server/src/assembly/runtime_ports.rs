//! 门面端口桥（主会话采纳 `AgentRuntime`，方案 S2）。
//!
//! 把 server 既有装配产物装成 `ava-harness` 门面（[`ava_harness::AgentRuntime`]）
//! 的端口与输入形态，使 S3/S4 的会话宿主切换只做「取产物 → 装端口 → 调门面」，
//! 不再复制装配逻辑：
//!
//! - [`resolved_model`]：`ResolvedProvider`（含 Provider 实例）→ 门面
//!   [`ResolvedModel`]（llm 流 + 裸名 + 视觉 + 能力）；
//! - [`RouterProviderResolver`]：门面 [`ProviderResolver`] 端口的生产实现，
//!   内部复用本层既有 `provider::resolve` + `provider::llm_stream`（不另立解析路径）；
//! - [`facade_parts`]：把宿主手工定型的 [`LoopConfig`] 无损拆成
//!   （`hooks` → `AgentInput.hooks`，其余 15 字段 → [`ConfigOverrides`]），
//!   避免宿主定制字段在门面装配时回落默认值造成行为漂移；
//! - [`static_compaction_factory`]：复用宿主已装配的压缩策略实例，交给门面挂
//!   `transform_context`（与宿主注入钩子组合，不覆盖）。
//!
//! 本模块由 `session_run::driver` 消费（主会话唯一执行路径：harness 门面）。

use std::sync::{Arc, Mutex};

use ava_harness::agent_runtime::{CompactionFactory, CompactionInput};
use ava_harness::compaction::strategy::CompactionStrategy;
use ava_harness::{ConfigOverrides, LoopConfig, ProviderResolver, ResolvedModel};

use super::provider::{llm_stream, resolve, ResolvedProvider};
use crate::providers::router::ProviderRouter;

/// 已解析 Provider 产物 → 门面模型产物（llm 流与视觉门控同源，不重新推断）。
pub fn resolved_model(resolved: &ResolvedProvider) -> ResolvedModel {
    ResolvedModel {
        llm: llm_stream(resolved),
        bare_model: resolved.bare_model.clone(),
        vision: resolved.vision,
        capabilities: resolved.capabilities.clone(),
    }
}

/// 门面模型解析端口的生产实现：`model`（`None` = 会话默认）经 Router 解析。
///
/// `partition_key` 语义同 [`resolve`]（`None` = 沿用当前索引）。
pub struct RouterProviderResolver {
    router: Arc<Mutex<ProviderRouter>>,
    partition_key: Option<String>,
    default_model: String,
}

impl RouterProviderResolver {
    pub fn new(
        router: Arc<Mutex<ProviderRouter>>,
        partition_key: Option<String>,
        default_model: impl Into<String>,
    ) -> Self {
        Self {
            router,
            partition_key,
            default_model: default_model.into(),
        }
    }
}

impl ProviderResolver for RouterProviderResolver {
    fn resolve(&self, model: Option<&str>) -> Result<ResolvedModel, String> {
        let resolved = resolve(
            &self.router,
            self.partition_key.as_deref(),
            &self.default_model,
            model,
        )?;
        Ok(resolved_model(&resolved))
    }
}

/// [`LoopConfig`] 的门面表达拆分产物。
pub struct FacadeParts {
    /// 宿主钩子（审批桥/压缩/request 快照等），原样进门面输入 `hooks`。
    pub hooks: ava_harness::LoopHooks,
    /// 除 `hooks` 外的全部字段（逐项覆盖门面装配后的 [`LoopConfig`]）。
    pub overrides: ConfigOverrides,
}

/// 宿主定型配置 → 门面输入形态（穷尽解构：新增 `LoopConfig` 字段会在此编译失败，
/// 强制补齐映射而不是静默回落默认值）。
///
/// 值等于 [`LoopConfig::new`] 缺省值的字段在往返后不可区分——但取值相同，
/// 语义无损。
pub fn facade_parts(config: LoopConfig) -> FacadeParts {
    let LoopConfig {
        model,
        vision,
        max_tokens,
        stream_usage,
        temperature,
        top_p,
        top_k,
        tool_execution,
        max_tool_steps,
        thinking,
        reasoning_effort,
        reasoning_efforts,
        thinking_format,
        max_retries,
        listeners,
        hooks,
    } = config;
    FacadeParts {
        hooks,
        overrides: ConfigOverrides {
            model: Some(model),
            vision: Some(vision),
            max_tokens: Some(max_tokens),
            stream_usage: Some(stream_usage),
            temperature,
            top_p,
            top_k,
            tool_execution: Some(tool_execution),
            max_tool_steps,
            thinking,
            reasoning_effort,
            reasoning_efforts,
            thinking_format,
            max_retries: Some(max_retries),
            listeners: Some(listeners),
        },
    }
}

/// 已有压缩策略实例 → 门面压缩工厂：宿主按 run 装配好策略与全部端口（含
/// emit/persist/ws_root/runtime_ctx），工厂直接返回同一实例，门面与宿主的
/// `context_usage` / 手工压缩 API 共享一份压缩状态，不产生第二份缓存。
pub fn static_compaction_factory(strategy: Arc<CompactionStrategy>) -> CompactionFactory {
    Box::new(move |_input: CompactionInput<'_>| Arc::clone(&strategy))
}

#[cfg(test)]
#[path = "runtime_ports_tests.rs"]
mod tests;
