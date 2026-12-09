//! `model_store` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use serial_test::serial;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use ava_providers::ModelEntry;

use ava_harness::transcript::UserPartition;

use super::{
    kind_to_str, model_secret_key, ModelPatch, ModelRecord, ModelStore, ModelStoreError,
    ProviderRow,
};
use crate::secrets::SecretStore;

/// 建独立临时目录（含 user.db + secrets.json），测试结束清理。
fn setup(name: &str) -> (ModelStore, PathBuf) {
    let dir = std::env::temp_dir().join(format!("ava_model_store_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let secrets = Arc::new(Mutex::new(SecretStore::new(&dir).unwrap()));
    (ModelStore::load(&dir, secrets), dir)
}

/// 最小可用记录。
fn rec(provider: &str, model_id: &str) -> ModelRecord {
    ModelRecord {
        id: String::new(),
        provider_name: provider.into(),
        model_id: model_id.into(),
        display_name: String::new(),
        base_url: None,
        protocol: None,
        kind: "chat".into(),
        entry: ModelEntry {
            id: String::new(),
            provider_id: provider.into(),
            model_id: model_id.into(),
            name: model_id.into(),
            kind: ava_providers::capabilities::ModelKind::Chat,
            status: "active".into(),
            description: None,
            context_window: None,
            input_tokens: None,
            output_tokens: None,
            prices: Vec::new(),
            raw: None,
            capabilities: None,
            input_modalities: Vec::new(),
            output_modalities: Vec::new(),
            features: Vec::new(),
            tags: Vec::new(),
            task_abilities: Vec::new(),
            vendor_tag: None,
            inference_provider: None,
            published_at: None,
        },
        source: "manual".into(),
        enabled: true,
        last_test_ok: None,
        last_test_at: None,
    }
}

#[test]
#[serial]
fn insert_forces_id_and_rejects_alias() {
    let (store, dir) = setup("insert_alias");
    let p = UserPartition::public(&dir);
    let mut r = rec("dashscope", "qwen-max");
    r.entry.id = "dirty:old".into();
    r.entry.provider_id = "dirty".into();
    let saved = store.insert(&p, r, None).unwrap();
    // 服务端强制覆写 id / entry 不变量，不接受客户端脏值。
    assert_eq!(saved.id, "dashscope:qwen-max");
    assert_eq!(saved.entry.id, "dashscope:qwen-max");
    assert_eq!(saved.entry.provider_id, "dashscope");
    assert_eq!(saved.display_name, "qwen-max");
    // 同 provider 同 model_id → 409 Conflict（拒绝别名）。
    let dup = store
        .insert(&p, rec("dashscope", "qwen-max"), None)
        .unwrap_err();
    assert!(matches!(dup, ModelStoreError::Conflict(_)));
    // 不同 provider 同 model_id 允许（跨供应商同名合法）。
    store.insert(&p, rec("openai", "qwen-max"), None).unwrap();
    assert_eq!(store.count(&p), 2);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn patch_partial_update_and_clear_inherit() {
    let (store, dir) = setup("patch_inherit");
    let p = UserPartition::public(&dir);
    let mut r = rec("local", "qwen3");
    r.base_url = Some("http://override/v1".into());
    store.insert(&p, r, None).unwrap();

    // 只改 display_name：其余字段不变。
    let patch = ModelPatch::from_json(&serde_json::json!({ "display_name": "通义" })).unwrap();
    let updated = store.update(&p, "local:qwen3", patch).unwrap();
    assert_eq!(updated.display_name, "通义");
    assert_eq!(updated.base_url.as_deref(), Some("http://override/v1"));

    // base_url 置空（null）→ 回继承（None）。
    let patch = ModelPatch::from_json(&serde_json::json!({ "base_url": null })).unwrap();
    let updated = store.update(&p, "local:qwen3", patch).unwrap();
    assert_eq!(updated.base_url, None);

    // 缺省 base_url → 不改（仍为 None）。
    let patch = ModelPatch::from_json(&serde_json::json!({ "kind": "embedding" })).unwrap();
    let updated = store.update(&p, "local:qwen3", patch).unwrap();
    assert_eq!(updated.kind, "embedding");
    assert_eq!(updated.base_url, None);

    // kind 与 entry.kind / capabilities.kind 保持对齐。
    assert_eq!(
        updated.entry.kind,
        ava_providers::capabilities::ModelKind::Embedding
    );

    // 空 PATCH 拒绝；不存在 id → NotFound。
    let empty = ModelPatch::from_json(&serde_json::json!({})).unwrap();
    assert!(store.update(&p, "local:qwen3", empty).is_err());
    let miss = ModelPatch::from_json(&serde_json::json!({ "enabled": false })).unwrap();
    assert!(matches!(
        store.update(&p, "local:missing", miss).unwrap_err(),
        ModelStoreError::NotFound(_)
    ));
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn api_key_written_and_masked() {
    let (store, dir) = setup("api_key");
    let p = UserPartition::public(&dir);
    store
        .insert(&p, rec("local", "m1"), Some("sk-abcdef123456"))
        .unwrap();
    // 明文不落表：记录与响应不含 key；掩码只回后四位。
    let got = store.get(&p, "local:m1").unwrap();
    assert!(!serde_json::to_string(&got).unwrap().contains("abcdef"));
    assert_eq!(
        store.api_key_masked(&p, "local", "m1").as_deref(),
        Some("****3456")
    );
    // update 重写同键。
    let patch = ModelPatch::from_json(&serde_json::json!({ "api_key": "sk-9999" })).unwrap();
    store.update(&p, "local:m1", patch).unwrap();
    assert_eq!(
        store.api_key_masked(&p, "local", "m1").as_deref(),
        Some("****9999")
    );
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn bare_name_multi_hits() {
    let (store, dir) = setup("bare_name");
    let p = UserPartition::public(&dir);
    store
        .insert(&p, rec("dashscope", "qwen-max"), None)
        .unwrap();
    store.insert(&p, rec("openai", "qwen-max"), None).unwrap();
    store.insert(&p, rec("openai", "gpt-x"), None).unwrap();
    let hits = store.get_by_model_name(&p, "qwen-max");
    assert_eq!(hits.len(), 2);
    let ids: Vec<&str> = hits.iter().map(|r| r.id.as_str()).collect();
    assert!(ids.contains(&"dashscope:qwen-max") && ids.contains(&"openai:qwen-max"));
    assert!(store.get_by_model_name(&p, "gpt-x").len() == 1);
    assert!(store.get_by_model_name(&p, "nope").is_empty());
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn delete_clears_key_and_reports_policies() {
    let (store, dir) = setup("delete_policy");
    let p = UserPartition::public(&dir);
    store.insert(&p, rec("local", "m1"), Some("sk-x")).unwrap();
    // 预置 model_policy 引用（P2-a 写入路径）。
    store.policy_set(&p, "autotitle", "local:m1").unwrap();
    let affected = store.delete(&p, "local:m1").unwrap();
    assert_eq!(affected, Some(vec!["autotitle".to_string()]));
    assert!(store.get(&p, "local:m1").is_none());
    // SecretStore 键被清。
    let has_key = store
        .secrets
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains_in(&p, &model_secret_key("local", "m1"));
    assert!(!has_key);
    // 策略行已清空。
    let conn = store.pool.get_in(&p).unwrap();
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM model_policy WHERE model_id = 'local:m1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 0);
    // 不存在的 id → None。
    assert!(store.delete(&p, "local:gone").unwrap().is_none());
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn policy_set_get_clear_round_trip() {
    let (store, dir) = setup("policy_round_trip");
    let p = UserPartition::public(&dir);
    // 无行 → None；all 为空。
    assert_eq!(store.policy_get(&p, "conversation"), None);
    assert!(store.policy_all(&p).is_empty());
    // 写入 → 读取；重复写覆盖（upsert）。
    store.policy_set(&p, "conversation", "local:m1").unwrap();
    store.policy_set(&p, "autotitle", "local:m2").unwrap();
    store.policy_set(&p, "conversation", "local:m2").unwrap();
    assert_eq!(
        store.policy_get(&p, "conversation").as_deref(),
        Some("local:m2")
    );
    assert_eq!(
        store.policy_get(&p, "autotitle").as_deref(),
        Some("local:m2")
    );
    assert_eq!(store.policy_all(&p).len(), 2);
    // 清空 → None；clear 无行返回 false。
    assert!(store.policy_clear(&p, "conversation"));
    assert!(!store.policy_clear(&p, "conversation"));
    assert_eq!(store.policy_get(&p, "conversation"), None);
    assert_eq!(store.policy_all(&p).len(), 1);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn group_key_update_rewrites_inherited_and_skips_overrides() {
    let (store, dir) = setup("group_key");
    let p = UserPartition::public(&dir);
    // 旧组键 + 两条继承副本（键 == 旧组键）+ 一条独立覆盖键 + 一条无键。
    store
        .secrets
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .set_in(&p, "provider:local", "sk-old-group")
        .unwrap();
    store
        .insert(&p, rec("local", "m1"), Some("sk-old-group"))
        .unwrap();
    store
        .insert(&p, rec("local", "m2"), Some("sk-old-group"))
        .unwrap();
    store
        .insert(&p, rec("local", "m3"), Some("sk-override-8888"))
        .unwrap();
    store.insert(&p, rec("local", "m4"), None).unwrap();

    let updated = store
        .update_group_api_key(&p, "local", "sk-new-group")
        .unwrap();
    // 继承副本（m1/m2）+ 无键（m4）→ 重写；独立覆盖（m3）→ 跳过。
    assert_eq!(updated, 3);
    // 组键已更新（锁即取即放，勿跨语句持有——后续 api_key_masked 内部会再锁）。
    assert_eq!(
        store
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_in(&p, "provider:local")
            .as_deref(),
        Some("sk-new-group")
    );
    // 继承副本拿到新键；覆盖键不受影响。
    assert_eq!(
        store.api_key_masked(&p, "local", "m1").as_deref(),
        Some("****roup")
    );
    assert_eq!(
        store.api_key_masked(&p, "local", "m2").as_deref(),
        Some("****roup")
    );
    assert_eq!(
        store.api_key_masked(&p, "local", "m3").as_deref(),
        Some("****8888")
    );
    assert_eq!(
        store.api_key_masked(&p, "local", "m4").as_deref(),
        Some("****roup")
    );
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn effective_values_fall_back_to_provider_row() {
    let (store, dir) = setup("effective");
    let p = UserPartition::public(&dir);
    let mut r = rec("local", "m1");
    r.protocol = Some("dashscope".into());
    store.insert(&p, r, None).unwrap();
    let rows = vec![ProviderRow {
        name: "local".into(),
        display_name: "Local".into(),
        base_url: "http://127.0.0.1/v1".into(),
        protocol: Some("openai".into()),
        builtin: true,
    }];
    let m = store.get(&p, "local:m1").unwrap();
    // base_url 继承行默认；protocol 模型覆盖优先。
    assert_eq!(m.effective_base_url(&rows), Some("http://127.0.0.1/v1"));
    assert_eq!(m.effective_protocol(&rows), Some("dashscope"));
    // 行 protocol 缺省回退 openai 兼容。
    assert_eq!(rows[0].effective_protocol(), "openai");
    // kind 往返：snake_case 字符串可还原枚举。
    assert_eq!(
        kind_to_str(ava_providers::capabilities::ModelKind::ImageGeneration),
        "image_generation"
    );
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}
