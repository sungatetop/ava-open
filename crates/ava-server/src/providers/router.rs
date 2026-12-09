//! Provider 路由。
//! 多 Provider 按默认模型 / 配置路由；复用 `ava-providers::ProviderRegistry`。

use std::collections::HashMap;
use std::sync::Arc;

use ava_providers::capabilities::ModelCapabilities;
use ava_providers::provider::Provider;
use ava_providers::ModelEntry;

/// 一行 providers 表的内存形态（可维护常量表；行不持密钥、不内嵌模型清单）。
///
/// 默认模型以单一字符串（`provider:model`）持久化于 settings 表；
/// 模型单源于 `models` 表（v14），本结构仅承载供应商行的 name / base_url。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProviderConfig {
    pub name: String,
    pub base_url: String,
}

/// 路由索引的密钥键函数（模型级键回退组键；由索引数据源闭包提供）。
pub type IndexKeyFn = Arc<dyn Fn(&str, &str) -> Option<String> + Send + Sync>;

/// 分区索引懒重建数据源（装配期注入，见 [`Self::set_index_source`]）：
/// 分区键（uid，公共根为空串）→ `(模型记录, 供应商行, 密钥键函数)`；
/// `None` = 该分区无数据源（保留现索引，resolve 走原报错路径）。
pub type IndexSource = Arc<
    dyn Fn(&str) -> Option<(Vec<super::ModelRecord>, Vec<super::ProviderRow>, IndexKeyFn)>
        + Send
        + Sync,
>;

/// 路由表：models 表记录 → 预构建 Provider 实例的内存索引。
pub struct ProviderRouter {
    /// 完整模型 id（`{provider}:{model_id}`）→ 路由条目（models 表内存索引，
    /// 权威路由键；启动与模型变更时由 [`Self::rebuild_models_index`] 重建）。
    models: HashMap<String, RouteModel>,
    default_model: Option<String>,
    /// 当前索引归属分区键（uid；`None` = 未标记，如测试直建）。请求分区与
    /// 此不一致时 [`Self::ensure_index_for`] 经数据源懒重建，消除「启动期
    /// 活跃身份 ≠ 请求身份」导致的 resolve 落空（多账号登录态共存时）。
    index_partition_key: Option<String>,
    /// 分区索引数据源（`None` = 未注入，懒重建跳过）。
    index_source: Option<IndexSource>,
}

/// models 表的路由条目（内存索引；能力查询直取 `entry`）。
#[derive(Clone)]
struct RouteModel {
    provider_name: String,
    model_id: String,
    enabled: bool,
    entry: ModelEntry,
    /// 生效 base_url（模型覆盖 > providers 行，索引构建时解析）；
    /// 预构建实例与模态任务目标（[`Self::resolve_modality_target`]）共用。
    effective_base_url: String,
    /// 生效协议（分发键；模型覆盖 > providers 行，缺省 openai）。
    effective_protocol: String,
    /// 按生效协议预构建的模型级 Provider 实例（生效 base_url/protocol/密钥已烘焙）。
    /// `None` = 分发失败（未知协议等），resolve 侧显式报「暂不支持」。
    provider: Option<Arc<dyn Provider>>,
}

impl ProviderRouter {
    pub fn new() -> Self {
        Self {
            models: HashMap::new(),
            default_model: None,
            index_partition_key: None,
            index_source: None,
        }
    }

    /// 分区键（uid；公共根为空串）——路由索引分区归属标识。
    pub fn partition_key(partition: &ava_harness::transcript::UserPartition) -> String {
        partition.uid().unwrap_or_default().to_string()
    }

    /// 注入分区索引懒重建数据源（装配期调用一次；闭包持 models store 与
    /// secrets，[`Self::ensure_index_for`] 在请求分区与索引分区不一致时拉取）。
    pub fn set_index_source(&mut self, source: IndexSource) {
        self.index_source = Some(source);
    }

    /// 保障索引与请求分区一致：不一致且有数据源时按该分区重建（幂等）。
    ///
    /// 调用方持 router 锁进入；数据源内部只触 models/secrets 锁（与模型
    /// CRUD 路径「先取数据后锁 router」不构成环）。无分区键（后台任务沿用
    /// 现索引）或无数据源（测试）为 no-op。
    pub fn ensure_index_for(&mut self, partition_key: Option<&str>) {
        let Some(key) = partition_key else {
            return;
        };
        if self.index_partition_key.as_deref() == Some(key) {
            return;
        }
        let Some(source) = &self.index_source else {
            return;
        };
        let Some((records, rows, key_fn)) = source(key) else {
            return;
        };
        tracing::info!(partition = %key, models = records.len(), "路由索引分区不一致，懒重建");
        self.rebuild_models_index(key, &records, &rows, |p, m| key_fn(p, m));
        self.index_partition_key = Some(key.to_string());
    }

    /// 依据 models 表记录重建内存索引（启动与每次模型变更后调用）。
    ///
    /// `partition_key` 标记索引归属分区（[`Self::ensure_index_for`] 的一致性
    /// 判定基准；测试可传任意标记）。`rows` 为 providers 表行（解析生效
    /// base_url/protocol）；`key_for_model` 由调用方提供（模型级密钥
    /// `model:{p}:{m}`，回退组键 `provider:{p}`）。每条记录按**生效协议**预构建
    /// 模型级 Provider 实例（P1-e 分发键 = 生效协议）；分发失败（未知协议等）
    /// 不预构建并告警，resolve 侧显式报「暂不支持」。
    pub fn rebuild_models_index(
        &mut self,
        partition_key: &str,
        records: &[super::ModelRecord],
        rows: &[super::ProviderRow],
        key_for_model: impl Fn(&str, &str) -> Option<String>,
    ) {
        self.index_partition_key = Some(partition_key.to_string());
        self.models.clear();
        for rec in records {
            let base_url = rec.effective_base_url(rows).unwrap_or_default().to_string();
            let protocol = rec.effective_protocol(rows).unwrap_or("openai").to_string();
            let provider = build_model_provider(
                &protocol,
                &base_url,
                key_for_model(&rec.provider_name, &rec.model_id),
                &rec.provider_name,
            );
            if let Err(err) = &provider {
                tracing::warn!(model = %rec.id, protocol = %protocol, err, "模型协议分发失败，resolve 将显式报错");
            }
            self.models.insert(
                rec.id.clone(),
                RouteModel {
                    provider_name: rec.provider_name.clone(),
                    model_id: rec.model_id.clone(),
                    enabled: rec.enabled,
                    entry: rec.entry.clone(),
                    effective_base_url: base_url,
                    effective_protocol: protocol,
                    provider: provider.ok(),
                },
            );
        }
    }

    /// 注册单条模型路由（Provider 实例由调用方预构建并烘焙密钥）。
    ///
    /// 常规路径走 [`Self::rebuild_models_index`]（按生效协议分发构建）；
    /// 本方法供 ACP stdio 兜底 Provider 与测试注入自建实例使用。
    pub fn register_route_model(&mut self, rec: super::ModelRecord, provider: Arc<dyn Provider>) {
        let base_url = rec.effective_base_url(&[]).unwrap_or_default().to_string();
        let protocol = rec.effective_protocol(&[]).unwrap_or("openai").to_string();
        self.models.insert(
            rec.id.clone(),
            RouteModel {
                provider_name: rec.provider_name,
                model_id: rec.model_id,
                enabled: rec.enabled,
                entry: rec.entry,
                effective_base_url: base_url,
                effective_protocol: protocol,
                provider: Some(provider),
            },
        );
    }

    /// 以 openai 兼容协议注册单条模型路由（entry 由 [`entry_from_input`] 构造）。
    ///
    /// 供集成测试与 ACP stdio 兜底等「Provider 实例已预构建并烘焙密钥」场景；
    /// 常规路径走 [`Self::rebuild_models_index`]（按生效协议分发构建）。
    pub fn register_openai_route(
        &mut self,
        provider_name: &str,
        model_id: &str,
        base_url: &str,
        provider: Arc<dyn Provider>,
    ) {
        let rec = super::ModelRecord {
            id: format!("{provider_name}:{model_id}"),
            provider_name: provider_name.to_string(),
            model_id: model_id.to_string(),
            display_name: model_id.to_string(),
            base_url: Some(base_url.to_string()),
            protocol: None,
            kind: "chat".into(),
            entry: entry_from_input(provider_name, model_id.to_string(), None, None),
            source: "manual".into(),
            enabled: true,
            last_test_ok: None,
            last_test_at: None,
        };
        self.register_route_model(rec, provider);
    }

    /// 解析模型标识 → 路由产物（models 表索引权威查表，**无前缀/首个 provider 兜底**）。
    ///
    /// 解析序：
    /// 1. 完整 id `provider:model_id` → models 表索引精确命中；
    /// 2. 裸模型名 → 索引唯一命中即用，**多命中报错**提示带前缀。
    fn resolve_route(&self, model: &str) -> Result<(RouteModel, String), String> {
        // 1) 完整 id：models 表索引精确命中。
        if let Some(route) = self.models.get(model) {
            if !route.enabled {
                return Err(format!("模型已停用: {model}"));
            }
            let bare = route.model_id.clone();
            return Ok((route.clone(), bare));
        }
        // 2) 裸模型名：唯一命中即用；多命中报错。
        let mut hits: Vec<&RouteModel> = self
            .models
            .values()
            .filter(|r| r.model_id == model)
            .collect();
        if hits.len() == 1 {
            let route = hits.remove(0);
            if !route.enabled {
                return Err(format!("模型已停用: {model}"));
            }
            let bare = route.model_id.clone();
            return Ok((route.clone(), bare));
        }
        if hits.len() > 1 {
            let mut names: Vec<String> = hits.iter().map(|r| r.provider_name.clone()).collect();
            names.sort();
            return Err(format!(
                "模型名 {model} 匹配到多个供应商（{}），请使用 provider:model 形式",
                names.join(", ")
            ));
        }
        Err(format!("未找到模型: {model}"))
    }

    /// 解析模型标识出可共享的 `Arc<dyn Provider>`（带错误信息；推荐入口）。
    ///
    /// 索引命中即复用预构建实例（模型级 base_url/protocol/密钥已烘焙）；
    /// 预构建失败（未知协议等）显式报「暂不支持」，不静默降级。
    pub fn resolve_arc_checked(&self, model: &str) -> Result<Arc<dyn Provider>, String> {
        let (route, _) = self.resolve_route(model)?;
        route
            .provider
            .ok_or_else(|| format!("模型 {model} 协议 {} 暂不支持", route.effective_protocol))
    }

    /// 按模型标识解析出可共享的 `Arc<dyn Provider>`（[`Self::resolve_arc_checked`]
    /// 的忽略错误形态，供旧调用点渐进迁移）。
    pub fn resolve_arc(&self, model: &str) -> Option<Arc<dyn Provider>> {
        self.resolve_arc_checked(model).ok()
    }

    /// 按模型标识解析 provider 名（[`Self::resolve_route`] 的同名解析序）。
    /// 窗口契约 request_context 登记的 provider 字段来源。
    pub fn resolve_name(&self, model: &str) -> Option<String> {
        self.resolve_route(model)
            .ok()
            .map(|(route, _)| route.provider_name)
    }

    /// 非文本模态任务的路由目标（P1-e-2：模态 handler 分发数据源）。
    ///
    /// 解析序同 [`Self::resolve_arc_checked`]（两级查表），返回生效
    /// provider/model/protocol/base_url，供 [`super::modality_handlers`] 分发。
    pub fn resolve_modality_target(
        &self,
        model: &str,
    ) -> Result<super::modality_handlers::ModalityTarget, String> {
        let (route, _) = self.resolve_route(model)?;
        Ok(super::modality_handlers::ModalityTarget {
            provider_name: route.provider_name,
            model_id: route.model_id,
            protocol: route.effective_protocol,
            base_url: route.effective_base_url,
        })
    }

    pub fn default_model(&self) -> Option<&str> {
        self.default_model.as_deref()
    }

    pub fn set_default_model(&mut self, model: String) {
        self.default_model = Some(model);
    }

    /// 查找模型对应的生效上下文输入窗口（用户配置的 `context_window`）。
    ///
    /// 查 models 表内存索引（完整 id 或裸名；裸名唯一命中即用，多命中取
    /// id 排序首个，保证确定性）。未配置或为 0 返回 `None`
    /// （引擎侧回退能力缓存 / 静态表）。
    pub fn model_context_window(&self, bare_model: &str) -> Option<u32> {
        self.model_entry_any(bare_model)
            .and_then(|m| m.to_capabilities().context_window_input)
            .filter(|w| *w > 0)
    }

    /// 查找模型管理配置的能力（含思考模式/强度）；查找序同 [`Self::model_context_window`]。
    pub fn model_capabilities(&self, bare_model: &str) -> Option<ModelCapabilities> {
        self.model_entry_any(bare_model)
            .map(|m| m.to_capabilities())
    }

    /// 按完整 id（`provider:model`）或裸模型名查找模型条目。
    ///
    /// 裸名多命中取 id 排序首个，保证确定性；仅 models 表索引（v14 起无
    /// configs 白名单兜底）。忽略 enabled——计费等只读用途与能力查询共用。
    pub(crate) fn model_entry_any(&self, model: &str) -> Option<ModelEntry> {
        if let Some(r) = self.models.get(model) {
            return Some(r.entry.clone());
        }
        let mut hits: Vec<(&String, &RouteModel)> = self
            .models
            .iter()
            .filter(|(_, r)| r.model_id == model)
            .collect();
        hits.sort_by(|a, b| a.0.cmp(b.0));
        hits.first().map(|(_, r)| r.entry.clone())
    }
}

/// 按生效协议构建模型级 Provider 实例（密钥由调用方按模型级→组键回退解析）。
///
/// 分发键 = 生效协议：openai → OpenAI 兼容客户端；dashscope → 原生接口
/// （聊天协议转换 + 分页同步）；gemini/anthropic → 各自原生客户端；
/// 未知协议 → Err「暂不支持」。
fn build_model_provider(
    protocol: &str,
    base_url: &str,
    api_key: Option<String>,
    provider_name: &str,
) -> Result<Arc<dyn Provider>, String> {
    match protocol {
        "openai" => Ok(build_openai_provider(
            &ProviderConfig {
                name: provider_name.to_string(),
                base_url: base_url.to_string(),
            },
            api_key.as_deref(),
        )),
        // DashScope：统一用原生接口（聊天协议转换 + 模型同步分页拉取）。
        "dashscope" => Ok(Arc::new(ava_providers::dashscope::DashScopeSource::new(
            provider_name.to_string(),
            api_key.unwrap_or_default(),
            base_url.to_string(),
        ))),
        "gemini" => Ok(Arc::new(ava_providers::gemini::GeminiClient::new(
            ava_providers::gemini::GeminiConfig::new(base_url, api_key.unwrap_or_default()),
        ))),
        "anthropic" => Ok(Arc::new(ava_providers::anthropic::AnthropicClient::new(
            ava_providers::anthropic::AnthropicConfig::new(base_url, api_key.unwrap_or_default()),
        ))),
        other => Err(format!("协议 {other} 暂不支持")),
    }
}

/// 根据 Provider 配置 + 可选 api_key 构造 OpenAI 兼容客户端（纯传输层）。
///
/// 用户手动编辑的能力落在数据层（`ModelEntry.capabilities`，见
/// [`ModelEntry::to_capabilities`]），不再注入到 client。
pub fn build_openai_provider(config: &ProviderConfig, api_key: Option<&str>) -> Arc<dyn Provider> {
    Arc::new(ava_providers::openai_compat::OpenAiClient::new(
        ava_providers::openai_compat::OpenAiConfig::new(
            config.base_url.clone(),
            api_key.map(std::string::ToString::to_string),
        ),
    ))
}

/// 由用户输入（模型名 + 可选能力）构建统一 `ModelEntry`——替代原 `ProviderModel`。
///
/// 用于新增/编辑供应商时把前端「裸模型名 + 能力 map」落库为统一模型数据结构；
/// 其余字段（价格/raw/模态）留空，待 `sync_models` 从接口拉取时补全。
pub fn entry_from_input(
    provider: &str,
    model_id: String,
    display_name: Option<String>,
    caps: Option<ModelCapabilities>,
) -> ModelEntry {
    // 按用户要求：不做 capabilities_for(model_id) 启发式推断。
    // 手工输入模型若未提供能力，一律用默认空对象，不基于模型名猜测。
    let mut caps = caps.unwrap_or_default();
    let kind = caps.effective_kind(&model_id);
    caps.kind = Some(kind);
    ModelEntry {
        id: format!("{provider}:{model_id}"),
        provider_id: provider.to_string(),
        model_id: model_id.clone(),
        name: display_name.unwrap_or_else(|| model_id.clone()),
        kind,
        status: "active".to_string(),
        description: None,
        context_window: caps.context_window_input,
        input_tokens: caps.context_window_input,
        output_tokens: caps.context_window_output,
        prices: Vec::new(),
        raw: None,
        capabilities: Some(caps),
        input_modalities: Vec::new(),
        output_modalities: Vec::new(),
        features: Vec::new(),
        tags: Vec::new(),
        task_abilities: Vec::new(),
        vendor_tag: None,
        inference_provider: None,
        published_at: None,
    }
}

impl Default for ProviderRouter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "router_tests.rs"]
mod tests;
