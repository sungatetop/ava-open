//! `square_models` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 内存 axum 服务模拟 square 清单端点 + 临时目录构造 ModelStore/SecretStore/
//! ProviderRouter，覆盖：chat 过滤与 entry 字段、幂等收敛、清单外软删、
//! 策略仅空写入、square 行端口重写、secrets 会话令牌、router 刷新。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::routing::get;
use axum::Json;
use serde_json::{json, Value};

use super::{gateway_base_url, sync_builtin_models, SyncOutcome};
use crate::providers::model_store::ModelStore;
use crate::providers::router::ProviderRouter;
use crate::secrets::SecretStore;
use ava_harness::transcript::UserPartition;

/// 全字段 chat 条目 + 一条 embedding 条目（应被 kind 过滤掉）。
fn catalog_payload(default: Value) -> Value {
    json!({
        "models": [
            {
                "id": "Qwen3.8-27B", "kind": "chat", "display_name": "Qwen3.8（27B）",
                "description": "企业内置对话模型", "reasoning": true,
                "capabilities": {"tools": true, "vision": true, "pdf": false,
                    "parallel_tool_calls": true, "streaming": true, "max_tool_rounds": 20},
                "context_window": 131072, "protocol": "openai",
                "credit_ratio": {"input": 1.0, "output": 4.0},
                "input_modalities": ["text", "image"], "output_modalities": ["text"]
            },
            {"id": "Emb-1", "kind": "embedding", "display_name": "向量模型"}
        ],
        "default_model_id": default
    })
}

/// 启动内存 mock square 清单端点，返回 base。
async fn spawn_square_mock(body: Value) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/square/v1/gateway/my/models",
        get(move || {
            // square REST 信封：ok() → {status, data}。
            let body = json!({"status": "success", "data": body.clone()});
            async move { Json(body) }
        }),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

/// 临时目录 + 存储三件套（测试结束自清理）。
struct Fixture {
    dir: std::path::PathBuf,
    /// 公共分区（显式构造，不依赖进程级 current_user）。
    partition: UserPartition,
    models: ModelStore,
    secrets: Arc<Mutex<SecretStore>>,
    router: Mutex<ProviderRouter>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fixture(tag: &str) -> Fixture {
    let dir =
        std::env::temp_dir().join(format!("ava_square_models_{}_{}", std::process::id(), tag));
    let _ = std::fs::remove_dir_all(&dir);
    let secrets = Arc::new(Mutex::new(SecretStore::new(&dir).unwrap()));
    let models = ModelStore::load(&dir, Arc::clone(&secrets));
    Fixture {
        partition: UserPartition::public(&dir),
        dir,
        models,
        secrets,
        router: Mutex::new(ProviderRouter::new()),
    }
}

async fn sync(fx: &Fixture, base: &str, port: u16) -> SyncOutcome {
    sync_builtin_models(
        &fx.partition,
        &fx.models,
        &fx.secrets,
        &fx.router,
        base,
        "sq-jwt",
        "ava-session-token",
        port,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn injects_chat_only_models_with_full_entry_and_defaults() {
    let base = spawn_square_mock(catalog_payload(json!("Qwen3.8-27B"))).await;
    let fx = fixture("inject");
    let outcome = sync(&fx, &base, 8765).await;

    // chat 过滤：仅 1 条，embedding 未注入。
    assert_eq!(outcome.upserted, 1);
    assert_eq!(outcome.soft_deleted, 0);
    let records = fx.models.list(&fx.partition);
    assert_eq!(records.len(), 1);
    let rec = &records[0];
    assert_eq!(rec.id, "square:Qwen3.8-27B");
    assert_eq!(rec.source, "builtin");
    assert_eq!(rec.kind, "chat");
    assert!(rec.enabled);
    assert_eq!(rec.base_url, None, "builtin 行回继承 square 行");
    // entry_json 收编 D3 全字段 + square_registry_url 冗余。
    let entry = &rec.entry;
    assert_eq!(entry.model_id, "Qwen3.8-27B");
    assert_eq!(entry.name, "Qwen3.8（27B）");
    assert_eq!(entry.description.as_deref(), Some("企业内置对话模型"));
    assert_eq!(entry.context_window, Some(131072));
    assert_eq!(
        entry.input_modalities,
        ["text".to_string(), "image".to_string()]
    );
    let raw = entry.raw.as_ref().unwrap();
    assert_eq!(raw["credit_ratio"]["output"], 4.0);
    assert_eq!(raw["reasoning"], true);
    assert_eq!(raw["protocol"], "openai");
    assert_eq!(raw["square_registry_url"], gateway_base_url(8765));
    // capabilities 对象解析进强类型（bool 字段无 default，square 侧须发全量对象）。
    let caps = entry.capabilities.as_ref().unwrap();
    assert!(caps.tools);
    assert!(caps.vision);
    assert_eq!(caps.max_tool_rounds, Some(20));

    // square 供应商行：builtin=1 + 动态端口 base_url + openai 协议。
    let rows = fx.models.list_provider_rows(&fx.partition);
    let square = rows.iter().find(|p| p.name == "square").unwrap();
    assert!(square.builtin);
    assert_eq!(square.base_url, gateway_base_url(8765));
    assert_eq!(square.protocol.as_deref(), Some("openai"));

    // secrets（D9）：provider:square ← 本次登录会话令牌。
    assert_eq!(
        fx.secrets
            .lock()
            .unwrap()
            .get_in(&fx.partition, "provider:square")
            .as_deref(),
        Some("ava-session-token")
    );

    // 默认模型策略：策略表为空 → 写入 square:default。
    assert_eq!(
        fx.models
            .policy_get(&fx.partition, "conversation")
            .as_deref(),
        Some("square:Qwen3.8-27B")
    );
    assert_eq!(
        outcome.default_model_id.as_deref(),
        Some("square:Qwen3.8-27B")
    );

    // router 刷新：新注入模型可解析。
    assert!(fx
        .router
        .lock()
        .unwrap()
        .resolve_name("square:Qwen3.8-27B")
        .is_some());
}

#[tokio::test]
async fn replay_is_idempotent_and_converges() {
    let base = spawn_square_mock(catalog_payload(json!("Qwen3.8-27B"))).await;
    let fx = fixture("idempotent");
    let first = sync(&fx, &base, 8765).await;
    let second = sync(&fx, &base, 8765).await;

    assert_eq!(
        first.default_model_id.as_deref(),
        Some("square:Qwen3.8-27B"),
        "首次注入写入默认策略"
    );
    assert_eq!(
        second.default_model_id, None,
        "重放不重复写策略（不覆盖已选）"
    );
    assert_eq!(fx.models.list(&fx.partition).len(), 1, "重复注入不增行");
    assert_eq!(
        fx.models
            .list_provider_rows(&fx.partition)
            .iter()
            .filter(|p| p.name == "square")
            .count(),
        1
    );
    assert_eq!(
        fx.models
            .policy_get(&fx.partition, "conversation")
            .as_deref(),
        Some("square:Qwen3.8-27B"),
        "重放不改已写策略"
    );
}

#[tokio::test]
async fn soft_deletes_models_missing_from_catalog() {
    let base = spawn_square_mock(catalog_payload(json!("Qwen3.8-27B"))).await;
    let fx = fixture("softdel");
    sync(&fx, &base, 8765).await;

    // 换清单：去掉 chat 条目，只剩 embedding → 原行软删。
    let base2 = spawn_square_mock(json!({
        "models": [{"id": "Emb-2", "kind": "embedding", "display_name": "向量2"}],
        "default_model_id": Value::Null
    }))
    .await;
    let outcome = sync(&fx, &base2, 8765).await;

    assert_eq!(outcome.upserted, 0);
    assert_eq!(outcome.soft_deleted, 1);
    let records = fx.models.list(&fx.partition);
    assert_eq!(records.len(), 1, "软删不物理删除");
    assert!(!records[0].enabled);
    assert_eq!(records[0].id, "square:Qwen3.8-27B");
    assert!(
        fx.router
            .lock()
            .unwrap()
            .resolve_name("square:Qwen3.8-27B")
            .is_none(),
        "软删后路由索引不含该模型"
    );
}

#[tokio::test]
async fn policy_only_written_when_scene_empty() {
    let base = spawn_square_mock(catalog_payload(json!("Qwen3.8-27B"))).await;
    let fx = fixture("policy");
    // 预置用户已选策略 → 注入不得覆盖。
    fx.models
        .policy_set(&fx.partition, "conversation", "custom:my-model")
        .unwrap();
    let outcome = sync(&fx, &base, 8765).await;
    assert_eq!(outcome.default_model_id, None);
    assert_eq!(
        fx.models
            .policy_get(&fx.partition, "conversation")
            .as_deref(),
        Some("custom:my-model")
    );

    // default 指向非 chat 条目（embedding）→ 不写策略。
    let fx2 = fixture("policy_nonchat");
    let base2 = spawn_square_mock(catalog_payload(json!("Emb-1"))).await;
    let outcome2 = sync(&fx2, &base2, 8765).await;
    assert_eq!(outcome2.default_model_id, None);
    assert_eq!(fx2.models.policy_get(&fx2.partition, "conversation"), None);

    // default 缺省 → 不写策略。
    let fx3 = fixture("policy_none");
    let base3 = spawn_square_mock(catalog_payload(Value::Null)).await;
    let outcome3 = sync(&fx3, &base3, 8765).await;
    assert_eq!(outcome3.default_model_id, None);
    assert_eq!(fx3.models.policy_get(&fx3.partition, "conversation"), None);
}

#[tokio::test]
async fn rewrites_provider_base_url_on_port_change() {
    let base = spawn_square_mock(catalog_payload(json!("Qwen3.8-27B"))).await;
    let fx = fixture("port");
    sync(&fx, &base, 8765).await;
    assert_eq!(
        fx.models
            .list_provider_rows(&fx.partition)
            .iter()
            .find(|p| p.name == "square")
            .unwrap()
            .base_url,
        gateway_base_url(8765)
    );
    // 端口变更 → square 行 base_url 重写（D11 例外）。
    sync(&fx, &base, 9000).await;
    assert_eq!(
        fx.models
            .list_provider_rows(&fx.partition)
            .iter()
            .find(|p| p.name == "square")
            .unwrap()
            .base_url,
        gateway_base_url(9000)
    );
}

#[tokio::test]
async fn fetch_failure_maps_to_err() {
    // 起一个「接受即断连」的本地监听：请求必然以传输错误失败，且不像
    // 「bind 后释放端口」那样存在端口被并行测试抢占的窗口（抢占会让连接成功、
    // 用例偶发失败）。
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_base = format!("http://{}", listener.local_addr().unwrap());
    let refuse = tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            drop(socket);
        }
    });
    let fx = fixture("deadbase");
    let err = sync_builtin_models(
        &fx.partition,
        &fx.models,
        &fx.secrets,
        &fx.router,
        &dead_base,
        "jwt",
        "token",
        8765,
    )
    .await
    .unwrap_err();
    refuse.abort();
    assert!(
        err.contains("清单拉取失败"),
        "错误应归一为清单拉取失败: {err}"
    );
    // 失败路径不落任何数据。
    assert!(fx.models.list(&fx.partition).is_empty());
    assert!(fx
        .secrets
        .lock()
        .unwrap()
        .get_in(&fx.partition, "provider:square")
        .is_none());
}

#[tokio::test]
async fn session_token_refreshed_on_relogin() {
    let base = spawn_square_mock(catalog_payload(json!("Qwen3.8-27B"))).await;
    let fx = fixture("relogin");
    let _ = sync(&fx, &base, 8765).await;
    // 模拟重新登录：直接再跑一次注入（同 base，不同会话令牌）。
    sync_builtin_models(
        &fx.partition,
        &fx.models,
        &fx.secrets,
        &fx.router,
        &base,
        "sq-jwt",
        "new-session-token",
        8765,
    )
    .await
    .unwrap();
    assert_eq!(
        fx.secrets
            .lock()
            .unwrap()
            .get_in(&fx.partition, "provider:square")
            .as_deref(),
        Some("new-session-token"),
        "D9：重新登录刷新会话令牌，无陈旧窗口"
    );
}

#[tokio::test]
async fn slow_endpoint_within_timeout_succeeds() {
    // 慢端点（1.5s < 客户端 10s 总超时）：经 sync 正常拉取并注入；
    // 真正的超时错误映射已在 square_gateway_client 测试（timeout_maps_to_error）覆盖。
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = axum::Router::new().route(
        "/square/v1/gateway/my/models",
        get(|| async {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            // square REST 信封：ok() → {status, data}。
            Json(json!({"status": "success", "data": catalog_payload(Value::Null)}))
        }),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let fx = fixture("timeout");
    let outcome = sync(&fx, &base, 8765).await;
    assert_eq!(outcome.upserted, 1);
}
