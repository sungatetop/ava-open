//! `store` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use ava_harness::transcript::UserPartition;
use serial_test::serial;
use std::fs;

fn tmpdir(name: &str) -> std::path::PathBuf {
    let dir =
        std::env::temp_dir().join(format!("ava_provider_store_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn cfg(name: &str) -> ProviderConfig {
    ProviderConfig {
        name: name.to_string(),
        base_url: "http://127.0.0.1/v1".to_string(),
    }
}

#[test]
#[serial]
fn put_list_roundtrip_persists() {
    let dir = tmpdir("put");
    let p = UserPartition::public(&dir);
    let mut store = ProviderStore::load(&dir);
    store.put(&p, cfg("qwen")).unwrap();
    store.set_default_model(&p, "qwen:Qwen3.8-27B".to_string());

    // 重新加载验证持久化（含 6 个预设供应商 + 新增的 qwen）。
    let reloaded = ProviderStore::load(&dir);
    assert!(reloaded.list(&p).iter().any(|c| c.name == "qwen"));
    assert_eq!(reloaded.get(&p, "qwen").unwrap(), cfg("qwen"));
    assert_eq!(reloaded.default_model(), Some("qwen:Qwen3.8-27B"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn rejects_invalid_config() {
    let dir = tmpdir("invalid");
    let p = UserPartition::public(&dir);
    let mut store = ProviderStore::load(&dir);
    let mut bad = cfg("bad");
    bad.base_url = "not-a-url".to_string();
    assert!(store.put(&p, bad).is_err());
    assert!(store
        .put(
            &p,
            ProviderConfig {
                name: "ok".into(),
                base_url: String::new()
            }
        )
        .is_err());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn put_and_remove() {
    let dir = tmpdir("remove");
    let p = UserPartition::public(&dir);
    let mut store = ProviderStore::load(&dir);
    store.put(&p, cfg("a")).unwrap();
    store.set_default_model(&p, "a:m1".to_string());

    // 删除默认模型所属 provider a → 默认模型清空。
    assert!(store.remove(&p, "a").unwrap());
    assert_eq!(store.default_model(), None);
    assert!(store.get(&p, "a").is_none());
    assert!(!store.remove(&p, "nonexistent").unwrap());

    // 内置（预设）供应商不允许删除。
    assert!(store.remove(&p, "openai").is_err());
    assert!(store.get(&p, "openai").is_some());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn seeds_presets_on_empty_db() {
    let dir = tmpdir("seed");
    let p = UserPartition::public(&dir);
    let store = ProviderStore::load(&dir);
    assert!(!store.list(&p).is_empty());
    assert!(store.get(&p, "openai").is_some());
    // 统一命名：aliyun → dashscope，kimi → moonshot（v11 迁移已删除旧名）。
    assert!(store.get(&p, "dashscope").is_some());
    assert!(store.get(&p, "moonshot").is_some());
    assert!(store.get(&p, "deepseek").is_some());
    let _ = fs::remove_dir_all(&dir);
}
