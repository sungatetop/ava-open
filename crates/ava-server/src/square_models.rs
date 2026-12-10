//! 内置模型注入编排（Phase 2 A2）：square 清单 → providers/models 落库
//! reconcile + 端口校验 + secrets 会话令牌 + 触发 router 刷新；幂等、可重入。
//!
//! 依赖收敛为窄参数（`ModelStore` / `SecretStore` / `ProviderRouter`），不依赖
//! `SharedState`（二进制侧类型），保持 lib 可测。调用方：企业登录收尾
//! （routes/enterprise_auth.rs，A3）传 `state.models` / `state.secrets` /
//! `state.router`。
//!
//! 语义（D9–D12）：
//! - square provider 行：`builtin=1`、`protocol=openai`、base_url 指向本实例
//!   square-gw 代理（动态端口，缺失或端口不一致时重写）；
//! - secrets `provider:square` ← 本次登录的 ava 会话令牌（harness Bearer 载体，
//!   login_guard 照常校验，代理 handler 据此定位活跃用户）；
//! - 模型 reconcile：`kind=="chat"` 过滤后全量镜像 upsert（`source="builtin"`），
//!   清单外 builtin 行软删（`enabled=false`，保留历史会话引用）；
//! - 默认模型策略：仅当策略表 `conversation` 为空且 default 为 chat 条目时写入，
//!   不覆盖用户已选。

use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};

use ava_harness::transcript::UserPartition;
use ava_providers::capabilities::ModelKind;
use ava_providers::{ModelEntry, ModelPrice};

use crate::providers::model_store::{model_or_group_key, ModelRecord, ModelStore, ProviderRow};
use crate::providers::router::ProviderRouter;
use crate::secrets::SecretStore;
use crate::square_gateway_client::SquareGatewayClient;

/// square 供应商组名（providers 行 / 模型 provider_name / secrets 组键共用）。
pub const SQUARE_PROVIDER_NAME: &str = "square";
/// 默认模型策略场景键（对齐 sessions / build_state 的字面量）。
pub const POLICY_SCENE_CONVERSATION: &str = "conversation";

/// square-gw 代理基址（本实例回环地址 + 动态端口；D9/D11）。
pub fn gateway_base_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/square-gw/v1")
}

/// 一次注入的落库结果（登录响应 / 手动同步透出）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncOutcome {
    /// 本次 upsert 的 chat 模型条数。
    pub upserted: usize,
    /// 软删（enabled=false）的清单外 builtin 模型条数。
    pub soft_deleted: usize,
    /// 实际写入策略表的默认模型 id（`square:{model_id}`；未写入 → None）。
    pub default_model_id: Option<String>,
}

/// 登录收尾 / 手动同步共用的注入入口。任一步失败即返回 Err（调用方降级
/// `model_sync:"failed"`，不影响登录本身）。
// 各参数分属不同存储/网关组件且生命周期各异，聚合结构体反而模糊依赖关系，
// 豁免参数数量上限。
#[allow(clippy::too_many_arguments)]
pub async fn sync_builtin_models(
    partition: &UserPartition,
    models: &ModelStore,
    secrets: &Arc<Mutex<SecretStore>>,
    router: &Mutex<ProviderRouter>,
    base: &str,
    jwt: &str,
    session_token: &str,
    port: u16,
) -> Result<SyncOutcome, String> {
    // 1) 拉取 square 清单（D3 契约；失败即 Err，调用方降级）。
    let client =
        SquareGatewayClient::new(base).map_err(|e| format!("square 网关客户端初始化失败: {e}"))?;
    let (items, default_model_id) = client
        .fetch_my_models(jwt)
        .await
        .map_err(|e| format!("内置模型清单拉取失败: {e}"))?;

    let gateway_base = gateway_base_url(port);

    // 2) square provider 行（D11：动态端口，缺失或端口不一致时重写）。
    models
        .ensure_builtin_provider_row(
            partition,
            ProviderRow {
                name: SQUARE_PROVIDER_NAME.to_string(),
                display_name: "平台内置".to_string(),
                base_url: gateway_base.clone(),
                protocol: Some("openai".to_string()),
                builtin: true,
            },
        )
        .map_err(|e| format!("写入 square 供应商行失败: {e}"))?;

    // 3) secrets（D9）：builtin 请求的 Bearer = 本次登录的 ava 会话令牌。
    secrets
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .set_in(
            partition,
            &format!("provider:{SQUARE_PROVIDER_NAME}"),
            session_token,
        )
        .map_err(|e| format!("写入内置供应商会话密钥失败: {e}"))?;

    // 4) 模型 reconcile（D12）：kind=="chat" 过滤 → 全量镜像 upsert。
    let mut chat_ids: Vec<String> = Vec::with_capacity(items.len());
    for item in items.iter().filter(|m| m.kind == "chat") {
        let record = builtin_record(item, &gateway_base);
        models
            .upsert_builtin(partition, &record)
            .map_err(|e| format!("注入内置模型 {} 失败: {e}", item.id))?;
        chat_ids.push(record.id);
    }
    let upserted = chat_ids.len();

    // 5) 软删本次清单外的 builtin 行（enabled=false）。
    let soft_deleted = models
        .disable_builtin_missing(partition, &chat_ids)
        .map_err(|e| format!("软删失效内置模型失败: {e}"))?;

    // 6) 默认模型策略（仅当策略表为空且 default 为本次 chat 条目，不覆盖用户已选）。
    let mut applied_default = None;
    if let Some(default_id) = default_model_id.as_deref() {
        let model_ref = format!("{SQUARE_PROVIDER_NAME}:{default_id}");
        if chat_ids.iter().any(|id| id == &model_ref)
            && models
                .policy_get(partition, POLICY_SCENE_CONVERSATION)
                .filter(|s| !s.is_empty())
                .is_none()
        {
            models
                .policy_set(partition, POLICY_SCENE_CONVERSATION, &model_ref)
                .map_err(|e| format!("写入默认模型策略失败: {e}"))?;
            applied_default = Some(model_ref);
        }
    }

    // 7) 重建路由索引（对齐 models CRUD 后的刷新链路）。
    rebuild_router_index(partition, models, secrets, router);

    Ok(SyncOutcome {
        upserted,
        soft_deleted,
        default_model_id: applied_default,
    })
}

/// 清单条目 → builtin 模型记录 + 能力全量（entry_json 收编 D3 全字段，
/// 另补 `square_registry_url` 冗余字段便于诊断；credit_ratio/reasoning/protocol
/// 进 `entry.raw` 原样透传）。
fn builtin_record(
    item: &crate::square_gateway_client::SquareGatewayModel,
    registry_base: &str,
) -> ModelRecord {
    let mut raw = Map::new();
    if let Some(v) = &item.credit_ratio {
        raw.insert("credit_ratio".to_string(), v.clone());
    }
    if let Some(v) = item.reasoning {
        raw.insert("reasoning".to_string(), Value::Bool(v));
    }
    if let Some(v) = &item.protocol {
        raw.insert("protocol".to_string(), Value::String(v.clone()));
    }
    raw.insert(
        "square_registry_url".to_string(),
        Value::String(registry_base.to_string()),
    );

    let capabilities = if item.capabilities.is_object() {
        serde_json::from_value(item.capabilities.clone()).ok()
    } else {
        None
    };

    let entry = ModelEntry {
        id: format!("{SQUARE_PROVIDER_NAME}:{}", item.id),
        provider_id: SQUARE_PROVIDER_NAME.to_string(),
        model_id: item.id.clone(),
        name: item.display_name.clone(),
        kind: ModelKind::Chat,
        status: "active".to_string(),
        description: item.description.clone(),
        context_window: item
            .context_window
            .filter(|v| *v > 0)
            .map(|v| v.min(i64::from(u32::MAX)) as u32),
        input_tokens: None,
        output_tokens: None,
        prices: Vec::<ModelPrice>::new(),
        raw: Some(Value::Object(raw)),
        capabilities,
        input_modalities: item.input_modalities.clone().unwrap_or_default(),
        output_modalities: item.output_modalities.clone().unwrap_or_default(),
        features: Vec::new(),
        tags: Vec::new(),
        task_abilities: Vec::new(),
        vendor_tag: None,
        inference_provider: None,
        published_at: None,
    };

    ModelRecord {
        id: format!("{SQUARE_PROVIDER_NAME}:{}", item.id),
        provider_name: SQUARE_PROVIDER_NAME.to_string(),
        model_id: item.id.clone(),
        display_name: item.display_name.clone(),
        base_url: None,
        protocol: None,
        kind: "chat".to_string(),
        entry,
        source: "builtin".to_string(),
        enabled: true,
        last_test_ok: None,
        last_test_at: None,
    }
}

/// 重建路由索引（镜像 main.rs `rebuild_models_index` 的调用形态）。
fn rebuild_router_index(
    partition: &UserPartition,
    models: &ModelStore,
    secrets: &Arc<Mutex<SecretStore>>,
    router: &Mutex<ProviderRouter>,
) {
    let records = models.list(partition);
    let rows = models.list_provider_rows(partition);
    let secrets_for_index = Arc::clone(secrets);
    let partition_for_index = partition.clone();
    let index_partition = ProviderRouter::partition_key(partition);
    router
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .rebuild_models_index(&index_partition, &records, &rows, move |provider, model| {
            model_or_group_key(
                &secrets_for_index
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                &partition_for_index,
                provider,
                model,
            )
        });
}

#[cfg(test)]
#[path = "square_models_tests.rs"]
mod tests;
