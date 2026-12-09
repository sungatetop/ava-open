//! `welcome::store` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::sessions::SessionInfo;
use ava_harness::transcript::UserPartition;
use serial_test::serial;

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_welcome_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn sample(greeting: &str, fingerprint: &str, generated_at: &str) -> WelcomeData {
    WelcomeData {
        greeting: greeting.to_string(),
        actions: defaults().actions,
        generated_at: generated_at.to_string(),
        fingerprint: fingerprint.to_string(),
        recent_greetings: Vec::new(),
    }
}

#[test]
#[serial]
fn save_load_roundtrip() {
    let dir = tmpdir("roundtrip");
    let store = WelcomeStore::new();
    let public = UserPartition::public(&dir);
    assert!(store.load(&public).is_none());

    let d = sample("你好", "fp1", chrono::Utc::now().to_rfc3339().as_str());
    store.save_atomic(&d, &public).unwrap();
    assert_eq!(store.load(&public).unwrap(), d);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn load_corrupt_json_returns_none() {
    let dir = tmpdir("corrupt");
    let store = WelcomeStore::new();
    let public = UserPartition::public(&dir);
    std::fs::write(dir.join("welcome.json"), "not json").unwrap();
    assert!(store.load(&public).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn fingerprint_stable_and_changes() {
    let s1 = SessionInfo {
        id: "a".into(),
        title: "t".into(),
        workspace_id: "w".into(),
        workspace_path: "p".into(),
        session_type: "chat".into(),
        updated_at: "2026-09-17T00:00:00Z".into(),
        agent_type: None,
        model_selection: None,
        archived_at: None,
    };
    let mut s2 = s1.clone();
    s2.id = "b".into();
    assert_eq!(
        WelcomeStore::fingerprint(&[s1.clone(), s2.clone()]),
        WelcomeStore::fingerprint(&[s2, s1.clone()])
    );
    let mut s3 = s1.clone();
    s3.updated_at = "2026-09-18T00:00:00Z".into();
    assert_ne!(
        WelcomeStore::fingerprint(&[s1]),
        WelcomeStore::fingerprint(&[s3])
    );
    assert_eq!(WelcomeStore::fingerprint(&[]), ":0");
}

#[test]
#[serial]
fn is_stale_by_fingerprint_and_time() {
    let now = chrono::Utc::now();
    let fresh = sample("g", "fp1", now.to_rfc3339().as_str());
    assert!(!WelcomeStore::is_stale(&fresh, "fp1"));
    assert!(WelcomeStore::is_stale(&fresh, "fp2"));

    let old = sample(
        "g",
        "fp1",
        (now - chrono::Duration::hours(25)).to_rfc3339().as_str(),
    );
    assert!(WelcomeStore::is_stale(&old, "fp1"));

    let bad_time = sample("g", "fp1", "not-a-time");
    assert!(WelcomeStore::is_stale(&bad_time, "fp1"));
}

#[test]
#[serial]
fn recent_greetings_head_inserts_previous_and_dedupes() {
    let mut prev = sample("上一版", "fp", "");
    prev.recent_greetings = vec!["上上版".into(), "上一版".into(), "  ".into()];
    assert_eq!(
        WelcomeStore::recent_greetings(Some(&prev)),
        vec!["上一版".to_string(), "上上版".to_string()]
    );
    assert!(WelcomeStore::recent_greetings(None).is_empty());
}

#[test]
#[serial]
fn recent_greetings_capped() {
    let mut prev = sample("g0", "fp", "");
    prev.recent_greetings = (1..10).map(|i| format!("g{i}")).collect();
    let recent = WelcomeStore::recent_greetings(Some(&prev));
    assert_eq!(recent.len(), RECENT_GREETINGS_CAP);
    assert_eq!(recent[0], "g0");
}

#[test]
#[serial]
fn welcome_path_resolves_user_partition() {
    let dir = tmpdir("partition");
    let store = WelcomeStore::new();

    // 公共分区：机器级根。
    let public = UserPartition::public(&dir);
    assert_eq!(store.path(&public), dir.join("welcome.json"));

    // 用户分区：users/<uid>/welcome.json，写入走分区路径。
    let private = UserPartition::for_user(&dir, "uid-welcome-path").unwrap();
    assert_eq!(
        store.path(&private),
        dir.join("users")
            .join("uid-welcome-path")
            .join("welcome.json")
    );
    store
        .save_atomic(
            &sample("私", "fp", chrono::Utc::now().to_rfc3339().as_str()),
            &private,
        )
        .unwrap();
    assert!(store.load(&private).is_some());

    // 其他用户读不到前者缓存（跨用户不可见）。
    let other = UserPartition::for_user(&dir, "uid-welcome-path2").unwrap();
    assert!(store.load(&other).is_none());

    let _ = std::fs::remove_dir_all(&dir);
}
