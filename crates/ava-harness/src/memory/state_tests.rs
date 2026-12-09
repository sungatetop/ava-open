//! `state` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn tmpdir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_mem_state_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn state_roundtrip() {
    let dir = tmpdir("roundtrip");
    let path = dir.join(EXTRACT_STATE_FILE);
    let state = ExtractState {
        sessions: BTreeMap::from([(
            "s1".into(),
            SessionCursor { cursor: Some("u1".into()), updated_at_ms: Some(7) },
        )]),
        last_consolidate_ms: Some(11),
        sessions_since_consolidate: 3,
    };
    save_state(&path, &state).unwrap();
    let loaded = load_state(&path);
    assert_eq!(loaded.sessions.len(), 1);
    assert_eq!(loaded.sessions.get("s1").unwrap().cursor.as_deref(), Some("u1"));
    assert_eq!(loaded.last_consolidate_ms, Some(11));
    assert_eq!(loaded.sessions_since_consolidate, 3);
    // 损坏文件 → 空 state（容忍脏数据）。
    std::fs::write(&path, "{not json").unwrap();
    assert!(load_state(&path).sessions.is_empty());
    // 旧版 state（无整合字段）→ serde default 兼容。
    std::fs::write(&path, r#"{"sessions":{}}"#).unwrap();
    let old = load_state(&path);
    assert_eq!(old.last_consolidate_ms, None);
    assert_eq!(old.sessions_since_consolidate, 0);
}

#[test]
fn consolidate_due_logic() {
    let week = CONSOLIDATE_MIN_INTERVAL_MS;
    // 会话数达标即到期。
    assert!(consolidate_due(5, Some(1000), 2000, 5, true));
    // 无记忆且会话数不足 → 不到期。
    assert!(!consolidate_due(1, None, 1000, 5, false));
    // 有记忆且从未整合 → 到期。
    assert!(consolidate_due(0, None, 1000, 5, true));
    // 有记忆但刚整合过且会话数不足 → 不到期。
    assert!(!consolidate_due(1, Some(1000), 1000 + week - 1, 5, true));
    // 超过最小间隔 → 到期。
    assert!(consolidate_due(1, Some(1000), 1000 + week, 5, true));
}
