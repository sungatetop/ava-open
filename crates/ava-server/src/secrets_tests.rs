//! `secrets` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 覆盖：v2 加密落盘 roundtrip、旧明文迁移（顶层 map 与 v2 混入明文）、AAD 键名绑定、
//! master.key 生成与持久复用、`AVA_MASTER_KEY` env 注入（不落盘 / 跨目录可解 / 非法值
//! fail loud）、空值拒绝、坏 JSON / 坏密文 fail loud、`set_in` 写前 reload 防丢更新、
//! 双用户分区隔离（路径 / 明文 / 主密钥 / 缓存互不串）。
//!
//! 全部操作显式携带 `UserPartition`（公共根或具名 uid），不依赖进程级
//! `current_user`，无串行约束；临时目录按测试名隔离。

use std::fs;
use std::path::{Path, PathBuf};

use ava_harness::transcript::UserPartition;

use super::*;

/// 按测试名隔离的临时目录（避免并行测试冲突），调用方负责首尾清理。
fn temp_dir(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ava_secrets_{}_{name}", std::process::id()))
}

/// 公共根分区（落盘路径 = 传入目录本身）。
fn public_partition(dir: &Path) -> UserPartition {
    UserPartition::partition_for(dir, None).unwrap()
}

/// 具名用户分区（落盘路径 = `<dir>/users/<uid>/`）。
fn user_partition(dir: &Path, uid: &str) -> UserPartition {
    UserPartition::partition_for(dir, Some(uid)).unwrap()
}

fn secrets_path(dir: &Path) -> PathBuf {
    dir.join("secrets.json")
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

/// 64 位 hex 主密钥（32 字节），用于 env 注入分支。
const TEST_HEX_KEY: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";

#[test]
fn roundtrip_and_no_plaintext_on_disk() {
    let dir = temp_dir("roundtrip");
    let _ = fs::remove_dir_all(&dir);
    let partition = public_partition(&dir);
    let mut store = SecretStore::new_with_master_key(&dir, None).unwrap();

    store
        .set_in(&partition, "provider:qwen", "sk-test-123")
        .unwrap();
    store
        .set_in(&partition, "telemetry:otlp", "Bearer abc")
        .unwrap();
    assert_eq!(
        store.get_in(&partition, "provider:qwen").as_deref(),
        Some("sk-test-123")
    );
    assert!(store.contains_in(&partition, "telemetry:otlp"));

    let raw = fs::read_to_string(secrets_path(&dir)).unwrap();
    assert!(raw.contains("\"version\": 2"));
    assert!(raw.contains("v2:"));
    assert!(!raw.contains("sk-test-123"));
    assert!(!raw.contains("Bearer abc"));

    // 重开实例：密文解密回明文。
    let reopened = SecretStore::new_with_master_key(&dir, None).unwrap();
    assert_eq!(
        reopened.get_in(&partition, "provider:qwen").as_deref(),
        Some("sk-test-123")
    );
    assert_eq!(
        reopened.get_in(&partition, "telemetry:otlp").as_deref(),
        Some("Bearer abc")
    );
    assert_eq!(reopened.keys_in(&partition).len(), 2);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn legacy_plaintext_store_is_migrated() {
    let dir = temp_dir("legacy_map");
    let _ = fs::remove_dir_all(&dir);
    let partition = public_partition(&dir);
    write_file(
        &secrets_path(&dir),
        r#"{"provider:legacy": "sk-old-plain"}"#,
    );

    let mut store = SecretStore::new_with_master_key(&dir, None).unwrap();
    assert_eq!(
        store.get_in(&partition, "provider:legacy").as_deref(),
        Some("sk-old-plain")
    );

    let raw = fs::read_to_string(secrets_path(&dir)).unwrap();
    assert!(!raw.contains("sk-old-plain"));
    assert!(raw.contains("v2:"));
    assert!(raw.contains("\"version\": 2"));

    // 迁移后增删照常。
    store.set_in(&partition, "k2", "v2").unwrap();
    store.remove_in(&partition, "provider:legacy").unwrap();
    let reopened = SecretStore::new_with_master_key(&dir, None).unwrap();
    assert_eq!(reopened.get_in(&partition, "k2").as_deref(), Some("v2"));
    assert!(!reopened.contains_in(&partition, "provider:legacy"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn v2_store_with_mixed_plaintext_entry_is_migrated() {
    let dir = temp_dir("legacy_mixed");
    let _ = fs::remove_dir_all(&dir);
    let partition = public_partition(&dir);
    write_file(
        &secrets_path(&dir),
        r#"{"version": 2, "data": {"a": "plain-entry"}}"#,
    );

    let store = SecretStore::new_with_master_key(&dir, None).unwrap();
    assert_eq!(
        store.get_in(&partition, "a").as_deref(),
        Some("plain-entry")
    );

    let raw = fs::read_to_string(secrets_path(&dir)).unwrap();
    assert!(!raw.contains("plain-entry"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn ciphertext_rebound_to_another_key_fails() {
    // AAD 绑定键名：a 名下的密文挪到 b 名下，写前重读解密必须失败（fail loud）。
    let dir = temp_dir("aad_binding");
    let _ = fs::remove_dir_all(&dir);
    let partition = public_partition(&dir);
    // env 注入主密钥不落盘，直接解析同一 env 值。
    let key = parse_master_key(TEST_HEX_KEY).unwrap();
    let ct = encrypt_value("sk-a", &key, "a").unwrap();
    write_file(
        &secrets_path(&dir),
        &format!(r#"{{"version": 2, "data": {{"b": "{ct}"}}}}"#),
    );

    let mut store = SecretStore::new_with_master_key(&dir, Some(TEST_HEX_KEY)).unwrap();
    let err = store.set_in(&partition, "k", "v").unwrap_err();
    assert!(matches!(err, SecretsError::Crypto(_)));
    assert!(err.to_string().contains("decrypt failed for key `b`"));
    // 读路径不阻断：按空态返回。
    assert_eq!(store.get_in(&partition, "b"), None);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn master_key_is_generated_once_and_reused() {
    let dir = temp_dir("master_key_reuse");
    let _ = fs::remove_dir_all(&dir);
    let partition = public_partition(&dir);
    let mut store1 = SecretStore::new_with_master_key(&dir, None).unwrap();

    // 首次写操作触发主密钥生成（惰性加载）。
    store1.set_in(&partition, "k", "v").unwrap();
    let key_path = dir.join("keys").join("master.key");
    assert!(key_path.exists());
    let content = fs::read_to_string(&key_path).unwrap();
    assert_eq!(BASE64.decode(content.trim()).unwrap().len(), MASTER_KEY_LEN);

    // 重开实例：主密钥文件不变（不重新生成），旧密文仍可解。
    let store2 = SecretStore::new_with_master_key(&dir, None).unwrap();
    assert_eq!(fs::read_to_string(&key_path).unwrap(), content);
    assert_eq!(store2.get_in(&partition, "k").as_deref(), Some("v"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn env_injected_master_key_is_not_persisted_and_works_across_dirs() {
    let dir1 = temp_dir("env_key_src");
    let dir2 = temp_dir("env_key_dst");
    let _ = fs::remove_dir_all(&dir1);
    let _ = fs::remove_dir_all(&dir2);
    let partition1 = public_partition(&dir1);
    let partition2 = public_partition(&dir2);

    let mut store = SecretStore::new_with_master_key(&dir1, Some(TEST_HEX_KEY)).unwrap();
    store.set_in(&partition1, "k", "secret-value").unwrap();
    assert!(!dir1.join("keys").join("master.key").exists());

    // secrets.json 迁到另一目录（无 master.key），同 env 主密钥可解（换机恢复语义）。
    fs::create_dir_all(&dir2).unwrap();
    fs::copy(secrets_path(&dir1), secrets_path(&dir2)).unwrap();
    let reopened = SecretStore::new_with_master_key(&dir2, Some(TEST_HEX_KEY)).unwrap();
    assert_eq!(
        reopened.get_in(&partition2, "k").as_deref(),
        Some("secret-value")
    );
    assert!(!dir2.join("keys").join("master.key").exists());

    let _ = fs::remove_dir_all(&dir1);
    let _ = fs::remove_dir_all(&dir2);
}

#[test]
fn invalid_env_master_key_fails_loud() {
    let dir = temp_dir("env_key_invalid");
    let _ = fs::remove_dir_all(&dir);
    let partition = public_partition(&dir);

    // 构造惰性：非法 env 主密钥在首次操作时 fail loud。
    let mut store = SecretStore::new_with_master_key(&dir, Some("not-a-valid-key")).unwrap();
    let err = store.set_in(&partition, "k", "v").unwrap_err();
    assert!(matches!(err, SecretsError::MasterKey(_)));

    // base64 可解但长度非 32 字节：同样 fail loud。
    let too_short = BASE64.encode(b"short");
    let mut store = SecretStore::new_with_master_key(&dir, Some(&too_short)).unwrap();
    let err = store.set_in(&partition, "k", "v").unwrap_err();
    assert!(matches!(err, SecretsError::MasterKey(_)));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn set_rejects_empty_value() {
    let dir = temp_dir("empty_value");
    let _ = fs::remove_dir_all(&dir);
    let partition = public_partition(&dir);
    let mut store = SecretStore::new_with_master_key(&dir, None).unwrap();

    let err = store.set_in(&partition, "k", "").unwrap_err();
    assert!(matches!(err, SecretsError::EmptyValue(_)));
    assert!(!store.contains_in(&partition, "k"));
    // 空值拒绝发生在写流程之前：不读盘也不落盘。
    assert!(!secrets_path(&dir).exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn corrupt_store_json_fails_loud() {
    let dir = temp_dir("corrupt_json");
    let _ = fs::remove_dir_all(&dir);
    let partition = public_partition(&dir);
    write_file(&secrets_path(&dir), "{not json");

    // 写前重读 fail loud（不静默清库），原文件保持不动。
    let mut store = SecretStore::new_with_master_key(&dir, None).unwrap();
    let err = store.set_in(&partition, "k", "v").unwrap_err();
    assert!(matches!(err, SecretsError::Json(_)));
    assert_eq!(fs::read_to_string(secrets_path(&dir)).unwrap(), "{not json");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn corrupt_ciphertext_fails_loud() {
    // nonce 长度非 12 字节（"AAAA" 解码 3 字节）：fail loud，不静默清库。
    let dir = temp_dir("corrupt_cipher");
    let _ = fs::remove_dir_all(&dir);
    let partition = public_partition(&dir);
    write_file(
        &secrets_path(&dir),
        r#"{"version": 2, "data": {"k": "v2:AAAA:BBBB"}}"#,
    );

    let mut store = SecretStore::new_with_master_key(&dir, None).unwrap();
    let err = store.set_in(&partition, "k2", "v").unwrap_err();
    assert!(matches!(err, SecretsError::Crypto(_)));
    assert!(err.to_string().contains("invalid nonce length for key `k`"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn set_resyncs_from_disk_before_writing() {
    // 实例 a 写入后，实例 b 另写一条；a 再写时先重读磁盘，三条都不丢。
    let dir = temp_dir("resync");
    let _ = fs::remove_dir_all(&dir);
    let partition = public_partition(&dir);
    let mut a = SecretStore::new_with_master_key(&dir, None).unwrap();
    a.set_in(&partition, "k", "v1").unwrap();

    let mut b = SecretStore::new_with_master_key(&dir, None).unwrap();
    b.set_in(&partition, "k2", "v2").unwrap();

    a.set_in(&partition, "k3", "v3").unwrap();

    let reopened = SecretStore::new_with_master_key(&dir, None).unwrap();
    assert_eq!(reopened.get_in(&partition, "k").as_deref(), Some("v1"));
    assert_eq!(reopened.get_in(&partition, "k2").as_deref(), Some("v2"));
    assert_eq!(reopened.get_in(&partition, "k3").as_deref(), Some("v3"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn user_partitions_are_isolated() {
    let dir = temp_dir("user_isolation");
    let _ = fs::remove_dir_all(&dir);
    let pa = user_partition(&dir, "uid-a");
    let pb = user_partition(&dir, "uid-b");
    let mut store = SecretStore::new_with_master_key(&dir, None).unwrap();

    store.set_in(&pa, "provider:x", "key-a").unwrap();
    store.set_in(&pb, "provider:x", "key-b").unwrap();
    store.set_in(&pb, "provider:only-b", "only-b").unwrap();

    // 同键各分区各自值；a 看不到 b 独有键；键名快照互不串。
    assert_eq!(store.get_in(&pa, "provider:x").as_deref(), Some("key-a"));
    assert_eq!(store.get_in(&pb, "provider:x").as_deref(), Some("key-b"));
    assert!(!store.contains_in(&pa, "provider:only-b"));
    assert_eq!(store.keys_in(&pa), vec!["provider:x".to_string()]);
    let mut keys_b = store.keys_in(&pb);
    keys_b.sort();
    assert_eq!(
        keys_b,
        vec!["provider:only-b".to_string(), "provider:x".to_string()]
    );

    // 落盘路径隔离：各自分区文件不包含对方明文（密文级互斥）。
    assert_ne!(pa.secrets_file(), pb.secrets_file());
    let raw_a = fs::read_to_string(pa.secrets_file()).unwrap();
    assert!(!raw_a.contains("key-b"));
    let raw_b = fs::read_to_string(pb.secrets_file()).unwrap();
    assert!(!raw_b.contains("key-a"));

    // 主密钥隔离：各分区独立生成 master.key。
    assert!(pa.secrets_keys_dir().join("master.key").exists());
    assert!(pb.secrets_keys_dir().join("master.key").exists());

    // 重开实例后隔离保持。
    let reopened = SecretStore::new_with_master_key(&dir, None).unwrap();
    assert_eq!(reopened.get_in(&pa, "provider:x").as_deref(), Some("key-a"));
    assert_eq!(reopened.get_in(&pb, "provider:x").as_deref(), Some("key-b"));
    assert!(!reopened.contains_in(&pa, "provider:only-b"));

    // 跨实例更新单分区不影响另一分区（写前重读只作用于目标分区）。
    let mut other = SecretStore::new_with_master_key(&dir, None).unwrap();
    other.set_in(&pa, "provider:x", "key-a2").unwrap();
    let fresh = SecretStore::new_with_master_key(&dir, None).unwrap();
    assert_eq!(fresh.get_in(&pa, "provider:x").as_deref(), Some("key-a2"));
    assert_eq!(fresh.get_in(&pb, "provider:x").as_deref(), Some("key-b"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn parse_master_key_accepts_hex_and_base64() {
    let key = parse_master_key(TEST_HEX_KEY).unwrap();
    assert_eq!(key.len(), MASTER_KEY_LEN);
    assert_eq!(key[0], 0xa1);
    assert_eq!(key[1], 0xb2);

    let bytes: [u8; MASTER_KEY_LEN] = core::array::from_fn(|i| i as u8);
    let from_b64 = parse_master_key(&BASE64.encode(bytes)).unwrap();
    assert_eq!(from_b64, bytes);

    // 非 32 字节 / 非法字符 / 空值：一律 MasterKey 错误。
    assert!(parse_master_key(&BASE64.encode(b"short")).is_err());
    assert!(parse_master_key("zzzz").is_err());
    assert!(parse_master_key("").is_err());
}
