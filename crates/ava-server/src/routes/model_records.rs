//! 模型级 CRUD 端点（P1-c：`models` 表为唯一数据主体）。
//!
//! - `POST   /v1/models`          新增模型记录（三要素校验：model_id / 生效 base_url /
//!   生效 API Key 缺一不可；复制语义：生效 base_url / protocol 即时快照进记录，
//!   api_key 缺省复制 provider 组键为模型级键，仍为空则 400）；
//! - `GET    /v1/models/{id}`     详情（含 effective base_url/protocol 继承|覆盖标注 + 密钥掩码）；
//! - `PATCH  /v1/models/{id}`     白名单部分更新（provider_name/model_id 不可变）；
//! - `DELETE /v1/models/{id}`     删除（返回被清退的策略场景，不静默改写默认）。
//!
//! 所有响应**永不回显 api_key 明文**，只回 `api_key_masked`。模型变更后同步
//! 重建路由内存索引（两级查表数据源）。

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use ava_providers::capabilities::ModelCapabilities;
use ava_providers::ModelPrice;

use ava_harness::transcript::UserPartition;

use crate::SharedState;
use ava_server::middleware::Identity;
use ava_server::providers::{
    entry_from_input, kind_to_str, model_or_group_key, ModelPatch, ModelRecord, ModelStore,
    ModelStoreError, ProviderRow,
};

/// 错误映射：Conflict → 409，NotFound → 404，Invalid → 400，Backend → 500。
fn store_err(e: ModelStoreError) -> (StatusCode, String) {
    match e {
        ModelStoreError::Conflict(m) => (StatusCode::CONFLICT, m),
        ModelStoreError::NotFound(m) => (StatusCode::NOT_FOUND, m),
        ModelStoreError::Invalid(m) => (StatusCode::BAD_REQUEST, m),
        ModelStoreError::Backend(m) => (StatusCode::INTERNAL_SERVER_ERROR, m),
    }
}

/// 一条模型记录的响应视图（含继承标注与密钥掩码）。
pub fn record_view(
    store: &ModelStore,
    partition: &UserPartition,
    rows: &[ProviderRow],
    rec: &ModelRecord,
) -> Value {
    let caps = rec.entry.to_capabilities();
    let owner = rows.iter().find(|p| p.name == rec.provider_name);
    json!({
        "id": rec.id,
        "provider_name": rec.provider_name,
        "provider_display_name": owner.map(|p| {
            if p.display_name.is_empty() { p.name.clone() } else { p.display_name.clone() }
        }),
        "provider_builtin": owner.map(|p| p.builtin),
        "model_id": rec.model_id,
        "display_name": rec.display_name,
        "kind": rec.kind,
        "source": rec.source,
        "enabled": rec.enabled,
        "base_url": rec.base_url,
        "protocol": rec.protocol,
        "effective": {
            "base_url": rec.effective_base_url(rows),
            "protocol": rec.effective_protocol(rows),
            "base_url_source": if rec.base_url.is_some() { "model" } else { "provider" },
            "protocol_source": if rec.protocol.is_some() { "model" } else { "provider" },
        },
        "api_key_masked": store.api_key_masked(partition, &rec.provider_name, &rec.model_id),
        "last_test_ok": rec.last_test_ok,
        "last_test_at": rec.last_test_at,
        "capabilities": caps,
        "context_window": rec.entry.context_window,
        "prices": rec.entry.prices,
        "task_abilities": rec.entry.task_abilities,
        "input_modalities": rec.entry.input_modalities,
        "output_modalities": rec.entry.output_modalities,
    })
}

/// POST /v1/models 请求体。
#[derive(Debug, Deserialize)]
pub struct CreateModelBody {
    pub provider_name: String,
    pub model_id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    /// `None` = 继承 providers.base_url。
    #[serde(default)]
    pub base_url: Option<String>,
    /// `None` = 继承 providers.protocol。
    #[serde(default)]
    pub protocol: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub capabilities: Option<ModelCapabilities>,
    #[serde(default)]
    pub prices: Option<Vec<ModelPrice>>,
    /// 缺省（None/空串）走继承分支：复制 provider 组键（若有）。
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
}

/// `POST /v1/models`：新增模型记录（UNIQUE(provider_name, model_id) 冲突 → 409）。
pub async fn create_model(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<CreateModelBody>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, String)> {
    let provider_name = body.provider_name.trim().to_string();
    let partition = identity.partition().clone();
    let rows = state.models.list_provider_rows(&partition);
    let row = rows.iter().find(|p| p.name == provider_name).ok_or_else(|| {
        (
            StatusCode::BAD_REQUEST,
            format!("unknown provider_name: {provider_name}（该供应商行不存在，请先在「服务商」页签创建）"),
        )
    })?;
    // A8/D13：平台内置 square 的模型清单由系统注入（A2 reconcile 直写 store，
    // 不走本路由），拒绝手动添加。其余供应商行——含 builtin 种子（openai、
    // 火山引擎等预置供应商）与 `custom` 占位行——均为用户维护入口：「服务商」
    // 页签填 Key → 刷新目录 → 批量导入正是这些行的正式添加路径。builtin 标记
    // 仅约束供应商行本身不可删改（见 providers.rs），不约束行内模型。
    if row.builtin && row.name == "square" {
        return Err((
            StatusCode::FORBIDDEN,
            "平台内置模型/供应商由系统管理".to_string(),
        ));
    }
    // 保存三要素校验：model_id / 生效 base_url / 生效 API Key 缺一不可。
    // 生效 base_url = 模型覆盖值（body.base_url）?? 供应商行 base_url。
    let model_id = body.model_id.trim().to_string();
    if model_id.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "model_id 不能为空".into()));
    }
    let effective_base_url = body
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| row.base_url.trim().to_string());
    if effective_base_url.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "缺少请求地址 base_url：请为模型填写，或先在「服务商」页签为该行配置 base_url".into(),
        ));
    }
    // 复制语义：生效 protocol 也即时复制进记录（body 覆盖值 ?? 行值）。
    let effective_protocol = body
        .protocol
        .clone()
        .filter(|s| !s.is_empty())
        .or_else(|| row.protocol.clone());
    let mut entry = entry_from_input(
        &provider_name,
        model_id.clone(),
        body.display_name.clone(),
        body.capabilities.clone(),
    );
    entry.prices = body.prices.clone().unwrap_or_default();
    let kind = body.kind.clone().unwrap_or_else(|| kind_to_str(entry.kind));
    let rec = ModelRecord {
        id: String::new(),
        provider_name: provider_name.clone(),
        model_id,
        display_name: body.display_name.clone().unwrap_or_default(),
        base_url: Some(effective_base_url),
        protocol: effective_protocol,
        kind,
        entry,
        source: body.source.clone().unwrap_or_else(|| "manual".into()),
        enabled: true,
        last_test_ok: None,
        last_test_at: None,
    };
    // api_key 继承分支：缺省时复制 provider 组键（若有）。
    let api_key = match body.api_key.as_deref() {
        Some(k) if !k.is_empty() => Some(k.to_string()),
        _ => state
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_in(&partition, &format!("provider:{provider_name}")),
    };
    // 三要素之 API Key：显式传入或组级继承后仍为空 → 400（保存三要素缺一不可）。
    let Some(api_key) = api_key else {
        return Err((
            StatusCode::BAD_REQUEST,
            "缺少 API Key：请填写密钥，或先在「服务商」页签为该供应商行设置 Key".into(),
        ));
    };
    let saved = state
        .models
        .insert(&partition, rec, Some(api_key.as_str()))
        .map_err(store_err)?;
    rebuild_model_index(&state, identity.partition());
    let view = record_view(&state.models, &partition, &rows, &saved);
    Ok((StatusCode::CREATED, Json(view)))
}

/// `GET /v1/models/{id}`：模型详情。
pub async fn get_model(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let partition = identity.partition().clone();
    let rec = state
        .models
        .get(&partition, &id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("模型不存在: {id}")))?;
    let rows = state.models.list_provider_rows(&partition);
    Ok(Json(record_view(&state.models, &partition, &rows, &rec)))
}

/// `PATCH /v1/models/{id}`：白名单部分更新（未知字段忽略；空 body → 400）。
pub async fn update_model(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let patch = ModelPatch::from_json(&body).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let partition = identity.partition().clone();
    // A8/D13：builtin 模型行只读（含仅改 enabled 也拒绝）；store 层语义不变，
    // A2 reconcile 仍可直写。记录不存在时交由 store 返回 404。
    if state
        .models
        .get(&partition, &id)
        .is_some_and(|rec| rec.source == "builtin")
    {
        return Err((StatusCode::FORBIDDEN, "平台内置模型由系统管理".to_string()));
    }
    let saved = state
        .models
        .update(&partition, &id, patch)
        .map_err(store_err)?;
    rebuild_model_index(&state, identity.partition());
    let rows = state.models.list_provider_rows(&partition);
    Ok(Json(record_view(&state.models, &partition, &rows, &saved)))
}

/// `DELETE /v1/models/{id}`：删除模型；返回被清退的策略场景键（不静默改写默认）。
pub async fn delete_model(
    State(state): State<SharedState>,
    identity: Identity,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let partition = identity.partition().clone();
    // 先取记录（删除后不再可查），供创作默认值联动清理定位 provider/model。
    let rec = state.models.get(&partition, &id);
    // A8/D13：builtin 模型行不可删除（store 层语义不变，A2 reconcile 软删直写）。
    if rec.as_ref().is_some_and(|r| r.source == "builtin") {
        return Err((StatusCode::FORBIDDEN, "平台内置模型由系统管理".to_string()));
    }
    match state.models.delete(&partition, &id).map_err(store_err)? {
        None => Err((StatusCode::NOT_FOUND, format!("模型不存在: {id}"))),
        Some(affected) => {
            // P1-f-3：清理 creative_defaults 中引用该模型的失效默认项。
            let creative_defaults_purged = rec
                .as_ref()
                .map(|r| {
                    state
                        .creative
                        .purge_defaults_for_model(&r.provider_name, &r.model_id)
                })
                .unwrap_or(0);
            rebuild_model_index(&state, identity.partition());
            Ok(Json(json!({
                "ok": true,
                "deleted": id,
                "affected_policies": affected,
                "creative_defaults_purged": creative_defaults_purged,
            })))
        }
    }
}

/// 场景模型策略端点（P2-a-1）：`model_policy` 表单源。
///
/// 场景键白名单从严（不预设全场景）；PUT 校验模型存在且 enabled，
/// `model_id: null` = 清空该场景（读取链自动回退 conversation）。
pub(super) const POLICY_SCENES: [&str; 3] = ["conversation", "autotitle", "embedding"];

/// `GET /v1/model-policy`：读全量场景策略（三键齐全，未配置为 null）。
pub async fn get_model_policy(State(state): State<SharedState>, identity: Identity) -> Json<Value> {
    let partition = identity.partition().clone();
    let rows = state.models.policy_all(&partition);
    let policy: serde_json::Map<String, Value> = POLICY_SCENES
        .iter()
        .map(|scene| {
            let model = rows
                .iter()
                .find(|(s, _)| s == scene)
                .map(|(_, m)| Value::String(m.clone()))
                .unwrap_or(Value::Null);
            (scene.to_string(), model)
        })
        .collect();
    Json(json!({ "policy": policy }))
}

/// `PUT /v1/model-policy`：写单场景策略（`{scene, model_id}`；`model_id: null` 清空）。
pub async fn set_model_policy(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let scene = body
        .get("scene")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if !POLICY_SCENES.contains(&scene) {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "未知场景键: {scene}（白名单: {}）",
                POLICY_SCENES.join(" | ")
            ),
        ));
    }
    let partition = identity.partition().clone();
    match body.get("model_id") {
        None | Some(Value::Null) => {
            state.models.policy_clear(&partition, scene);
            Ok(Json(
                json!({ "ok": true, "scene": scene, "model_id": null }),
            ))
        }
        Some(Value::String(raw)) => {
            let id = raw.trim();
            if id.is_empty() {
                return Err((StatusCode::BAD_REQUEST, "model_id 不能为空".into()));
            }
            let rec = state
                .models
                .get(&partition, id)
                .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("模型不存在: {id}")))?;
            if !rec.enabled {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("模型已停用，不能设为场景策略: {id}"),
                ));
            }
            state
                .models
                .policy_set(&partition, scene, id)
                .map_err(store_err)?;
            if scene == "conversation" {
                spawn_butler_activation_after_model_update(&state, identity.uid());
            }
            Ok(Json(json!({ "ok": true, "scene": scene, "model_id": id })))
        }
        Some(_) => Err((
            StatusCode::BAD_REQUEST,
            "model_id 必须为字符串或 null".into(),
        )),
    }
}

/// 默认对话模型更新后，先刷新当前座位路由，再重试尚未成功的 butler 装配。
pub(crate) fn spawn_butler_activation_after_model_update(state: &SharedState, uid: &str) {
    let Some(owner) = state.seat.current() else {
        return;
    };
    if owner.uid() != uid || !owner.is_active() {
        return;
    }
    rebuild_model_index(state, owner.partition());
    let sessions = std::sync::Arc::clone(&state.sessions);
    let channels = std::sync::Arc::clone(&state.channels);
    let agent_teams = std::sync::Arc::clone(&state.agent_teams);
    tokio::spawn(async move {
        if let Err(error) =
            ava_server::butler::activation::activate(&sessions, &channels, &agent_teams, owner).await
        {
            tracing::warn!(%error, "默认模型配置后重试 butler 激活失败");
        }
    });
}

/// 模型变更后重建路由内存索引（两级查表数据源；providers 实例不变，无需全量 rebuild）。
///
/// 供模型 CRUD 与组级密钥更新（`PUT /v1/providers/{name}/key`）复用：
/// 预构建实例烘焙了密钥，组键变更后必须重建索引才能生效。
pub(crate) fn rebuild_model_index(
    state: &SharedState,
    partition: &ava_harness::transcript::UserPartition,
) {
    let records = state.models.list(partition);
    let rows = state.models.list_provider_rows(partition);
    let secrets = std::sync::Arc::clone(&state.secrets);
    let index_partition =
        ava_server::providers::router::ProviderRouter::partition_key(partition);
    state
        .router
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .rebuild_models_index(&index_partition, &records, &rows, move |provider, model| {
            model_or_group_key(
                &secrets
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                partition,
                provider,
                model,
            )
        });
}

/// `POST /v1/models/{target}/test`：统一测试入口。
///
/// `target` 为模型完整 id（models 表命中）→ **模型级测试**（生效 base_url/protocol +
/// 该模型密钥）；否则回退供应商级测试（旧契约保持）。
pub async fn test_model(
    State(state): State<SharedState>,
    identity: Identity,
    Path(target): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    if state.models.get(identity.partition(), &target).is_some() {
        return test_model_inner(&state, identity.partition(), &target).await;
    }
    crate::routes::models::test_provider(State(state), identity, Path(target), Json(body)).await
}

/// 模型级连通性测试：openai 协议 → 真实最小 chat + 顺带能力探测（P2-④）；
/// dashscope / gemini / anthropic 协议 → 原生目录鉴权探测（免聊天计费）。
async fn test_model_inner(state: &SharedState, partition: &UserPartition, id: &str) -> Json<Value> {
    let Some(rec) = state.models.get(partition, id) else {
        return Json(json!({ "target": id, "kind": "model", "ok": false, "error": "模型不存在" }));
    };
    let rows = state.models.list_provider_rows(partition);
    let base_source = if rec.base_url.is_some() {
        "model"
    } else {
        "provider"
    };
    let proto_source = if rec.protocol.is_some() {
        "model"
    } else {
        "provider"
    };
    let effective_base = rec
        .effective_base_url(&rows)
        .unwrap_or_default()
        .to_string();
    let effective_protocol = rec
        .effective_protocol(&rows)
        .unwrap_or("openai")
        .to_string();
    let key = state
        .secrets
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_in(
            partition,
            &ava_server::providers::model_secret_key(&rec.provider_name, &rec.model_id),
        )
        .unwrap_or_default()
        .to_string();
    let mut out = json!({
        "target": id,
        "kind": "model",
        "model_id": rec.model_id,
        "effective": {
            "base_url": effective_base,
            "protocol": effective_protocol,
            "base_url_source": base_source,
            "protocol_source": proto_source,
        },
        "api_key_masked": state.models.api_key_masked(partition, &rec.provider_name, &rec.model_id),
    });
    if key.is_empty() {
        // 未配置 Key 的测试同样落状态（P1-4：行内徽章可见「未连通」）。
        state.models.record_test_result(partition, id, false);
        out["ok"] = json!(false);
        out["error"] = json!("该模型未配置 API Key");
        return Json(out);
    }
    let start = std::time::Instant::now();
    let (ok, error): (bool, Option<String>) = match effective_protocol.as_str() {
        "openai" => {
            // 采样参数取该模型记录里保存的配置：部分模型对取值有硬约束
            // （Kimi 3.1 要求 temperature=1、火山引擎同类不接受 0 温度），
            // 用硬编码值测会把「配置正确」的模型误判为不可用。
            let sampling = rec.entry.capabilities.as_ref().and_then(|c| c.sampling);
            let r = ava_server::providers::verify_openai_key(
                &effective_base,
                &key,
                &rec.model_id,
                sampling.as_ref(),
            )
            .await;
            if r.ok {
                // 测试通过后顺带探测 tools/vision（P2-④）：仅 2xx 正例落库，结果透出到响应。
                let probed =
                    probe_capabilities_persist(state, partition, id, &rec, &effective_base, &key)
                        .await;
                if !probed.is_empty() {
                    out["probed"] = json!(probed);
                }
            }
            (r.ok, r.error)
        }
        "dashscope" | "gemini" | "anthropic" => {
            let source = ava_providers::model_sources::ModelSyncSource {
                id: rec.provider_name.clone(),
                api_key: key,
            };
            match ava_providers::model_sources::create_model_source(&source) {
                Some(mlp) => {
                    let entries = mlp.list_models().await;
                    if entries.is_empty() {
                        (false, Some("目录探测返回空（鉴权失败或网络不可达）".into()))
                    } else {
                        (true, None)
                    }
                }
                None => (false, Some(format!("{} 模型源构造失败", rec.provider_name))),
            }
        }
        other => (false, Some(format!("协议 {other} 的模型测试暂未接入"))),
    };
    // 测试结果落状态（P1-4）：行内徽章 + 最近测试时间，替代一次性 toast。
    state.models.record_test_result(partition, id, ok);
    out["ok"] = json!(ok);
    out["latency_ms"] = json!(start.elapsed().as_millis() as u64);
    out["error"] = json!(error);
    Json(out)
}

/// openai 协议测试通过后的顺带能力探测（P2-④ + ADR-002）：tools / vision 各发一个最小
/// 请求，thinking_format 则实测哪种关思考形态生效；仅 **2xx 正例**写入 capabilities
/// （ModelPatch 整体替换），返回探测通过的维度名列表（透出到测试响应 `probed`，前端 toast 提示）。
///
/// 按维度独立判断是否跳过：tools/vision 已为 true 跳过该项；thinking_format 已有
/// 显式配置（`Some`）时跳过探测（显式优先，ADR-002 D1），为 `None` 才探测并写入。
/// 失败不写 false——网关兼容性差异大，误标「不支持」比不标更糟。
async fn probe_capabilities_persist(
    state: &SharedState,
    partition: &UserPartition,
    id: &str,
    rec: &ModelRecord,
    base_url: &str,
    api_key: &str,
) -> Vec<String> {
    let mut patched = rec.entry.capabilities.clone().unwrap_or_default();
    let need_bools = !(patched.tools && patched.vision);
    let need_thinking = patched.thinking_format.is_none();
    if !need_bools && !need_thinking {
        return Vec::new();
    }
    let sampling = patched.sampling;
    let mut probed = Vec::new();
    if need_bools {
        let (tools_ok, vision_ok) = ava_providers::openai_compat::probe_capabilities(
            base_url,
            api_key,
            &rec.model_id,
            sampling.as_ref(),
        )
        .await;
        if !patched.tools && tools_ok == Some(true) {
            patched.tools = true;
            probed.push("工具调用".to_string());
        }
        if !patched.vision && vision_ok == Some(true) {
            patched.vision = true;
            probed.push("视觉输入".to_string());
        }
    }
    if need_thinking {
        if let Some(format) =
            ava_providers::openai_compat::probe_thinking_format(
                base_url,
                api_key,
                &rec.model_id,
                sampling.as_ref(),
            )
            .await
        {
            patched.thinking_format = Some(format);
            probed.push("思考开关协议".to_string());
        }
    }
    if probed.is_empty() {
        return Vec::new();
    }
    let patch = ModelPatch {
        capabilities: Some(patched),
        ..ModelPatch::default()
    };
    if let Err(e) = state.models.update(partition, id, patch) {
        tracing::warn!(id, error = %e, "能力探测结果落库失败");
        return Vec::new();
    }
    // 探测写入后重建路由内存索引：否则审核器等运行期调用方仍读到旧能力
    // （thinking_format=None 退回 DeepSeek 形态），新值要等下次 CRUD 才生效。
    rebuild_model_index(state, partition);
    probed
}
