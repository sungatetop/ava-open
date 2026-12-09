//! `storage` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use crate::orchestration::model::{OrchestrationGraph, SessionStatus};
use ava_harness::transcript::UserPartition;
use serial_test::serial;

/// 测试用公共分区（未登录态对齐公共根落盘）。
fn pub_partition(dir: &Path) -> UserPartition {
    UserPartition::public(dir)
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_orch_{name}_{}", std::process::id()));
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn sample_session(id: &str) -> OrchestrationSession {
    OrchestrationSession {
        id: id.to_string(),
        name: "测试编排".into(),
        description: None,
        workspace_path: "/tmp/ws".into(),
        graph: OrchestrationGraph::default(),
        status: SessionStatus::Idle,
        created_at: "2026-09-01T00:00:00Z".into(),
        updated_at: "2026-09-01T00:00:00Z".into(),
        total_usage: Default::default(),
        publish: None,
        conversation_variables: Default::default(),
    }
}

#[test]
#[serial]
fn session_roundtrip_and_remove() {
    let root = temp_dir("crud");
    let store = OrchestrationStore::new(&pub_partition(&root), root.join("ws"));

    assert!(store.load_session("s1").unwrap().is_none());
    store.save_session(&sample_session("s1")).unwrap();
    let loaded = store.load_session("s1").unwrap().expect("exists");
    assert_eq!(loaded.name, "测试编排");

    let list = store.list_sessions().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, "s1");

    // workspace 目录创建。
    let ws = store.ensure_workspace("s1").unwrap();
    assert!(ws.exists());

    store.remove_session("s1").unwrap();
    assert!(store.load_session("s1").unwrap().is_none());
    assert!(!ws.exists());

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn find_session_file_across_workspaces() {
    let data_dir = temp_dir("cross");
    // 两个不同 workspace 的 store（不同 project-dir → 不同编排根目录）。
    let store_a = OrchestrationStore::new(&pub_partition(&data_dir), data_dir.join("ws-a"));
    let store_b = OrchestrationStore::new(&pub_partition(&data_dir), data_dir.join("ws-b"));
    assert_ne!(store_a.orchestration_root(), store_b.orchestration_root());

    store_a.save_session(&sample_session("in-a")).unwrap();
    store_b.save_session(&sample_session("in-b")).unwrap();

    // 跨工作区查找：任一 store 的会话都能从公共分区定位到。
    let found = find_session_file(&pub_partition(&data_dir), "in-a").expect("found in-a");
    assert!(found.starts_with(store_a.orchestration_root()));
    assert!(find_session_file(&pub_partition(&data_dir), "in-b").is_some());
    assert!(find_session_file(&pub_partition(&data_dir), "missing").is_none());

    // with_root 构造的 store 可读写定位到的会话。
    let relocated = OrchestrationStore::with_root(found.parent().map(Path::to_path_buf).unwrap());
    let loaded = relocated.load_session("in-a").unwrap().expect("exists");
    assert_eq!(loaded.name, "测试编排");

    let _ = fs::remove_dir_all(&data_dir);
}

#[test]
#[serial]
fn reconcile_running_marks_interrupted() {
    let root = temp_dir("reconcile");
    let store = OrchestrationStore::new(&pub_partition(&root), root.join("ws"));
    let mut s = sample_session("s2");
    s.status = SessionStatus::Running;
    store.save_session(&s).unwrap();

    store.reconcile_running();
    let loaded = store.load_session("s2").unwrap().unwrap();
    assert_eq!(loaded.status, SessionStatus::Interrupted);

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn run_triplets_roundtrip() {
    let root = temp_dir("runs");
    let store = OrchestrationStore::new(&pub_partition(&root), root.join("ws"));
    let graph = OrchestrationGraph::default();

    // 创建 run + graph 快照。
    store.create_run("s3", "r1", &graph).unwrap();
    let run_dir = store
        .orchestration_root()
        .join("s3")
        .join("runs")
        .join("r1");
    assert!(run_dir.join("graph.json").exists());

    // journal 追加 + 回放。
    let ev_started = super::super::model::RunJournalEvent::NodeStarted {
        node_id: "a".into(),
        ts: "2026-09-13T00:00:00Z".into(),
    };
    store.append_journal("s3", "r1", &ev_started).unwrap();
    let replay = store.read_journal("s3", "r1").unwrap();
    assert_eq!(replay.len(), 1);
    assert!(matches!(
        replay[0],
        super::super::model::RunJournalEvent::NodeStarted { .. }
    ));

    // state 读写 + 摘要 + latest。
    let state = super::super::model::RunState::fresh("r1", &graph);
    store.save_run_state("s3", "r1", &state).unwrap();
    let loaded = store.load_run_state("s3", "r1").unwrap().unwrap();
    assert_eq!(loaded.run_id, "r1");
    let summaries = store.list_runs("s3");
    assert_eq!(summaries.len(), 1);
    assert_eq!(store.latest_run_id("s3"), Some("r1".to_string()));

    // 删除会话连带运行历史。
    store.remove_session("s3").unwrap();
    assert!(!run_dir.exists());

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn gc_runs_keeps_recent() {
    let root = temp_dir("gc");
    let store = OrchestrationStore::new(&pub_partition(&root), root.join("ws"));
    let graph = OrchestrationGraph::default();
    for i in 0..55 {
        store.create_run("s4", &format!("r{i}"), &graph).unwrap();
        // mtime 精度不足时保证顺序：微调目录内容。
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let remaining = store.list_run_dirs("s4");
    assert_eq!(remaining.len(), RUN_KEEP);

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn published_snapshot_roundtrip_and_cleanup() {
    let root = temp_dir("publish");
    let store = OrchestrationStore::new(&pub_partition(&root), root.join("ws"));
    store.save_session(&sample_session("s5")).unwrap();

    // 未发布 → None。
    assert!(store.load_published("s5").unwrap().is_none());

    // 保存快照 → 读回一致。
    let snapshot = super::super::model::PublishedSnapshot {
        publish: super::super::model::PublishInfo {
            version: 1,
            published_at: "2026-09-14T00:00:00Z".into(),
            input_schema: Vec::new(),
            note: Some("首版".into()),
        },
        graph: OrchestrationGraph::default(),
    };
    store.save_published("s5", &snapshot).unwrap();
    let loaded = store.load_published("s5").unwrap().unwrap();
    assert_eq!(loaded.publish, snapshot.publish);

    // 删除会话连带发布快照（`<id>/` 递归清理）。
    store.remove_session("s5").unwrap();
    assert!(store.load_published("s5").unwrap().is_none());

    // 下架幂等（不存在也不报错）。
    store.remove_published("s5").unwrap();

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn versions_roundtrip_and_gc() {
    let root = temp_dir("versions");
    let store = OrchestrationStore::new(&pub_partition(&root), root.join("ws"));

    // 未有任何版本 → 空列表 / 加载 None。
    assert!(store.list_versions("s6").is_empty());
    assert!(store.load_version("s6", 1).unwrap().is_none());

    let mk_snapshot = |v: u32, nodes: usize| super::super::model::PublishedSnapshot {
        publish: super::super::model::PublishInfo {
            version: v,
            published_at: format!("2026-09-14T00:00:{v:02}Z"),
            input_schema: Vec::new(),
            note: Some(format!("v{v}")),
        },
        graph: OrchestrationGraph {
            nodes: (0..nodes)
                .map(|i| super::super::model::Node {
                    id: format!("n{i}"),
                    node_type: super::super::model::NodeType::Start,
                    label: format!("节点{i}"),
                    config: None,
                    position: super::super::model::Position { x: 0.0, y: 0.0 },
                    metadata: None,
                    parent_id: None,
                })
                .collect(),
            edges: Vec::new(),
            version: 1,
            ..Default::default()
        },
    };

    // 保存 v1/v2 → 列表倒序 + 按版本读取。
    store.save_version("s6", &mk_snapshot(1, 2)).unwrap();
    store.save_version("s6", &mk_snapshot(2, 3)).unwrap();
    let versions = store.list_versions("s6");
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0].publish.version, 2);
    assert_eq!(versions[0].node_count, 3);
    assert_eq!(versions[1].publish.version, 1);
    let v1 = store.load_version("s6", 1).unwrap().unwrap();
    assert_eq!(v1.publish.note, Some("v1".into()));
    assert_eq!(v1.graph.nodes.len(), 2);

    // GC：写入 22 版仅保留最近 VERSION_KEEP 版（最旧的 v1/v2 被清理）。
    for v in 3..=22u32 {
        store.save_version("s6", &mk_snapshot(v, 1)).unwrap();
    }
    let versions = store.list_versions("s6");
    assert_eq!(versions.len(), VERSION_KEEP);
    assert_eq!(versions[0].publish.version, 22);
    assert_eq!(versions.last().expect("last").publish.version, 3);
    assert!(store.load_version("s6", 1).unwrap().is_none());

    // 删除会话连带版本历史。
    store.remove_session("s6").unwrap();
    assert!(store.list_versions("s6").is_empty());

    let _ = fs::remove_dir_all(&root);
}
