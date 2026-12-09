#![allow(deprecated)]
//! `session_query` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use ava_harness::transcript::{Session, UserPartition};
use serial_test::serial;
use std::path::Path;
use std::sync::Arc;

/// 独立临时 data_dir + workspace（测试间互不干扰）。
fn setup(tag: &str) -> (PathBuf, PathBuf) {
    let data_dir =
        std::env::temp_dir().join(format!("ava_session_query_{}_{}", std::process::id(), tag));
    let _ = std::fs::remove_dir_all(&data_dir);
    let workspace = data_dir.join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    (data_dir, workspace)
}

/// 清理临时数据目录。
fn cleanup(data_dir: PathBuf) {
    let _ = std::fs::remove_dir_all(data_dir);
}

/// 在 workspace 对应 store 中写两份 transcript（会话 0x1-1 / 0x2-2）。
fn seed_sessions(data_dir: &Path, workspace: &Path) {
    let store = SessionStore::new(data_dir, workspace).unwrap();
    let mut s1 = Session::open_or_start(&store.store_dir, workspace, "0x1-1").unwrap();
    s1.append_user("u1", "We decided to use Postgres for the orders database")
        .unwrap();
    let mut s2 = Session::open_or_start(&store.store_dir, workspace, "0x2-2").unwrap();
    s2.append_user("u1", "Unrelated chat about lunch").unwrap();
    s2.append_assistant(
        "a1",
        "The migration plan for orders lives in docs/migration.md",
        "",
        &[],
    )
    .unwrap();
}

/// 测试辅助：执行工具，返回 `(模型面文本, details)`；错误降为 message 文本。
async fn run(tool: &dyn AgentTool, args: Value) -> Result<(String, Value), String> {
    let call = ToolCall {
        id: "t".into(),
        name: tool.definition().name,
        arguments: args,
    };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .map(|r| {
            let text = match r.content.first() {
                Some(ContentBlock::Text { text }) => text.clone(),
                _ => String::new(),
            };
            (text, r.details)
        })
        .map_err(|e| e.message)
}

#[tokio::test]
async fn session_search_hits_and_excludes_caller_session() {
    let (data_dir, workspace) = setup("hits");
    seed_sessions(&data_dir, &workspace);
    // 调用方为 0x2-2：其自身内容（含 "orders"）不得出现在结果中。
    let tool = SessionSearch::new(
        UserPartition::public(&data_dir),
        workspace.clone(),
        "0x2-2".into(),
    );
    let (text, details) = run(&tool, json!({ "query": "orders" })).await.unwrap();
    assert!(text.contains("Session search results (1)"));
    assert!(text.contains("Session 0x1-1"));
    assert!(text.contains("Postgres"));
    assert!(!text.contains("0x2-2"));
    assert_eq!(details["truncated"], json!(false));
    assert_eq!(details["results"].as_array().unwrap().len(), 1);
    cleanup(data_dir);
}

#[tokio::test]
async fn session_search_empty_result_message() {
    let (data_dir, workspace) = setup("empty");
    seed_sessions(&data_dir, &workspace);
    let tool = SessionSearch::new(
        UserPartition::public(&data_dir),
        workspace.clone(),
        "0x1-1".into(),
    );
    let (text, _) = run(&tool, json!({ "query": "nonexistent-marker-xyz" }))
        .await
        .unwrap();
    assert_eq!(text, "No prior session matches found.");
    cleanup(data_dir);
}

#[tokio::test]
async fn session_search_requires_query() {
    let (data_dir, workspace) = setup("req");
    let tool = SessionSearch::new(
        UserPartition::public(&data_dir),
        workspace.clone(),
        "0x1-1".into(),
    );
    let err = run(&tool, json!({})).await.unwrap_err();
    assert!(err.contains("'query' is required"));
    cleanup(data_dir);
}

#[tokio::test]
async fn session_read_returns_window_with_default_span() {
    let (data_dir, workspace) = setup("read");
    seed_sessions(&data_dir, &workspace);
    let tool = SessionRead::new(UserPartition::public(&data_dir), workspace.clone());
    // 缺省窗口 ±2：seq 1 的前后条都在窗口内。
    let (text, details) = run(&tool, json!({ "session_id": "0x2-2", "seq": 1 }))
        .await
        .unwrap();
    assert!(text.contains("Session 0x2-2 — context around seq 1"));
    assert!(text.contains("seq 0 [user] Unrelated chat about lunch"));
    assert!(text.contains("seq 1 [assistant] The migration plan for orders"));
    assert_eq!(details["items"], json!(2));
    cleanup(data_dir);
}

#[tokio::test]
async fn session_read_rejects_traversal_and_bad_seq() {
    let (data_dir, workspace) = setup("guard");
    seed_sessions(&data_dir, &workspace);
    let tool = SessionRead::new(UserPartition::public(&data_dir), workspace.clone());
    let err = run(&tool, json!({ "session_id": "../0x1-1", "seq": 0 }))
        .await
        .unwrap_err();
    assert!(err.contains("非法会话 id"));
    let err = run(&tool, json!({ "session_id": "0x1-1", "seq": 99 }))
        .await
        .unwrap_err();
    assert!(err.contains("no item at seq 99"));
    let err = run(&tool, json!({ "session_id": "0x1-1", "seq": -1 }))
        .await
        .unwrap_err();
    assert!(err.contains("'seq' must be a non-negative integer"));
    cleanup(data_dir);
}

#[tokio::test]
async fn session_tools_are_scoped_to_workspace() {
    let (data_dir, workspace_a) = setup("scoped");
    let workspace_b = data_dir.join("ws-b");
    std::fs::create_dir_all(&workspace_b).unwrap();
    seed_sessions(&data_dir, &workspace_a);
    let store_b = SessionStore::new(&data_dir, &workspace_b).unwrap();
    let mut s = Session::open_or_start(&store_b.store_dir, &workspace_b, "0x9-9").unwrap();
    s.append_user("u1", "ISOLATED_MARKER in workspace B")
        .unwrap();

    // 接线在 workspace A 的工具：B 的会话既搜不到也读不到。
    let search = SessionSearch::new(
        UserPartition::public(&data_dir),
        workspace_a.clone(),
        "0x1-1".into(),
    );
    let (text, _) = run(&search, json!({ "query": "ISOLATED_MARKER" }))
        .await
        .unwrap();
    assert_eq!(text, "No prior session matches found.");
    let read = SessionRead::new(UserPartition::public(&data_dir), workspace_a.clone());
    let err = run(&read, json!({ "session_id": "0x9-9", "seq": 0 }))
        .await
        .unwrap_err();
    assert!(err.contains("no item at seq 0") || err.contains("os error"));
    cleanup(data_dir);
}

#[test]
#[serial]
fn normalize_workspace_path_equivalents() {
    // verbatim 前缀（canonicalize 产物）与用户可见路径等价。
    assert_eq!(
        normalize_workspace_path(r"\\?\C:\ws\a"),
        normalize_workspace_path("C:/ws/a")
    );
    assert_eq!(
        normalize_workspace_path(r"\\?\UNC\srv\share"),
        normalize_workspace_path(r"\\srv\share")
    );
    // 分隔符与尾分隔符归一。
    assert_eq!(normalize_workspace_path(r"C:\ws\a\"), "C:/ws/a");
}

#[test]
#[serial]
fn current_scope_schema_has_no_workspace_param() {
    let search = SessionSearch::new(
        UserPartition::public(Path::new("d")),
        PathBuf::from("w"),
        "0x1-1".into(),
    );
    assert!(search.definition().input_schema["properties"]
        .get("workspace")
        .is_none());
    let read = SessionRead::new(UserPartition::public(Path::new("d")), PathBuf::from("w"));
    assert!(read.definition().input_schema["properties"]
        .get("workspace")
        .is_none());
}

#[tokio::test]
async fn allowed_scope_searches_given_workspace() {
    let (data_dir, workspace_a) = setup("scope_allowed");
    let workspace_b = data_dir.join("ws-b");
    std::fs::create_dir_all(&workspace_b).unwrap();
    seed_sessions(&data_dir, &workspace_a);
    let store_b = SessionStore::new(&data_dir, &workspace_b).unwrap();
    let mut s = Session::open_or_start(&store_b.store_dir, &workspace_b, "0x9-9").unwrap();
    s.append_user("u1", "CROSS_WS_MARKER in workspace B")
        .unwrap();

    let scope = SessionQueryScope::Allowed(vec![workspace_a.clone(), workspace_b.clone()]);
    let search = SessionSearch::new(
        UserPartition::public(&data_dir),
        workspace_a.clone(),
        "0x1-1".into(),
    )
    .with_scope(scope);
    assert!(search.definition().input_schema["properties"]
        .get("workspace")
        .is_some());

    // 传入带尾分隔符的工作空间路径：归一化后命中 B。
    let ws_arg = format!(
        "{}{}",
        workspace_b.to_string_lossy(),
        std::path::MAIN_SEPARATOR_STR
    );
    let (text, _) = run(
        &search,
        json!({ "query": "CROSS_WS_MARKER", "workspace": ws_arg }),
    )
    .await
    .unwrap();
    assert!(text.contains("0x9-9"), "{text}");

    // 省略 workspace：回退构造期工作空间 A（看不到 B 的内容）。
    let (text, _) = run(&search, json!({ "query": "CROSS_WS_MARKER" }))
        .await
        .unwrap();
    assert_eq!(text, "No prior session matches found.");
    cleanup(data_dir);
}

#[tokio::test]
async fn allowed_scope_rejects_out_of_list_workspace() {
    let (data_dir, workspace_a) = setup("scope_denied");
    let outside = data_dir.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    seed_sessions(&data_dir, &workspace_a);
    let scope = SessionQueryScope::Allowed(vec![workspace_a.clone()]);

    let search = SessionSearch::new(
        UserPartition::public(&data_dir),
        workspace_a.clone(),
        "0x1-1".into(),
    )
    .with_scope(scope.clone());
    let err = run(
        &search,
        json!({ "query": "orders", "workspace": outside.to_string_lossy() }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("workspace not allowed"), "{err}");

    let read =
        SessionRead::new(UserPartition::public(&data_dir), workspace_a.clone()).with_scope(scope);
    let err = run(
        &read,
        json!({ "session_id": "0x1-1", "seq": 0, "workspace": outside.to_string_lossy() }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("workspace not allowed"), "{err}");
    cleanup(data_dir);
}
