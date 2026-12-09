//! `store` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use serde_json::json;
use serial_test::serial;

fn temp_root(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("ava_workflow_store_{}_{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn sample_program() -> WorkflowProgram {
    serde_json::from_value(json!({"name": "demo", "steps": []})).unwrap_or_else(|_| unreachable!())
}

fn sample_state(run_id: &str, updated_at: &str) -> RunState {
    let mut state = RunState::new(run_id, &sample_program(), "ws");
    state.updated_at = updated_at.to_string();
    state
}

#[test]
#[serial]
fn program_and_state_round_trip() {
    let root = temp_root("roundtrip");
    let store = RunStore { root: root.clone() };
    store.write_program("run-a", &sample_program());
    assert_eq!(
        store.read_program("run-a").map(|p| p.name),
        Some("demo".to_string())
    );
    assert_eq!(store.read_program("run-missing"), None);

    let state = sample_state("run-a", "2026-09-13T10:00:00+00:00");
    store.write_state("run-a", &state);
    let back = store
        .read_state("run-a")
        .unwrap_or_else(|| panic!("state missing"));
    assert_eq!(back.run_id, state.run_id);
    assert_eq!(back.name, state.name);
    assert_eq!(back.status, state.status);
    assert_eq!(back.updated_at, state.updated_at);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn gc_keeps_newest_by_updated_at_and_skips_active() {
    let root = temp_root("gc");
    let store = RunStore { root: root.clone() };
    // 三个终态 run（updated_at 递增）+ 一个无终态 run + 活跃 run。
    for (id, at) in [
        ("r-old", "2026-01-01T00:00:00+00:00"),
        ("r-mid", "2026-01-02T00:00:00+00:00"),
        ("r-new", "2026-01-03T00:00:00+00:00"),
    ] {
        store.write_state(id, &sample_state(id, at));
    }
    std::fs::create_dir_all(root.join("r-crashed")).unwrap_or_else(|_| panic!("mkdir"));
    std::fs::create_dir_all(root.join("active")).unwrap_or_else(|_| panic!("mkdir"));

    // 保留 2 个 + 活跃 run 豁免：最旧的 r-old 与无终态的 r-crashed 应被清理。
    store.gc(2, "active");
    assert!(root.join("r-new").exists(), "newest must survive");
    assert!(root.join("r-mid").exists(), "second newest must survive");
    assert!(!root.join("r-old").exists(), "oldest must be collected");
    assert!(
        !root.join("r-crashed").exists(),
        "crashed run must be collected first"
    );
    assert!(root.join("active").exists(), "skipped run must survive");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn list_states_sorts_by_started_at_desc() {
    let root = temp_root("list");
    let store = RunStore { root: root.clone() };
    store.write_state("a", &sample_state("a", "2026-01-01T00:00:00+00:00"));
    store.write_state("b", &sample_state("b", "2026-01-02T00:00:00+00:00"));
    let ids: Vec<String> = store.list_states().into_iter().map(|s| s.run_id).collect();
    assert_eq!(ids, vec!["b".to_string(), "a".to_string()]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn invalid_run_id_is_rejected() {
    let store = RunStore {
        root: std::env::temp_dir().join("ava_workflow_store_invalid"),
    };
    assert!(store.run_dir("../escape").is_none());
    assert!(store.run_dir("a/b").is_none());
    assert!(store.run_dir("a\\b").is_none());
    assert!(store.run_dir("").is_none());
}
