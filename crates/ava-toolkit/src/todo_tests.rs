//! `todo` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use std::sync::Arc;

fn tmpdir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_todo_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 测试执行辅助：返回 details（Err 映射回 message，保持旧断言语义）。
async fn run(tool: &TodoWrite, arguments: Value) -> Result<Value, String> {
    let call = ToolCall { id: "t".into(), name: "TodoWrite".into(), arguments };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .map(|r| r.details)
        .map_err(|f| f.message)
}

#[test]
fn validation_rejects_empty_list() {
    assert_eq!(
        validate_todos(&[]),
        Err(String::from("todos must not be empty"))
    );
}

#[test]
fn validation_rejects_empty_content() {
    let items = vec![TodoItem {
        id: String::new(),
        content: "  ".into(),
        active_form: "Fix".into(),
        status: TodoStatus::Pending,
    }];
    assert_eq!(
        validate_todos(&items),
        Err(String::from("todo content must not be empty"))
    );
}

#[test]
fn validation_rejects_empty_active_form() {
    let items = vec![TodoItem {
        id: String::new(),
        content: "Fix".into(),
        active_form: "".into(),
        status: TodoStatus::Pending,
    }];
    assert_eq!(
        validate_todos(&items),
        Err(String::from("todo activeForm must not be empty"))
    );
}

#[test]
fn assign_ids_reuses_old_id_by_content_and_generates_new() {
    let old = vec![TodoItem {
        id: "todo-old".into(),
        content: "a".into(),
        active_form: "Do a".into(),
        status: TodoStatus::Completed,
    }];
    let mut items = vec![
        TodoItem {
            id: String::new(),
            content: "a".into(),
            active_form: "Do a".into(),
            status: TodoStatus::Pending,
        },
        TodoItem {
            id: String::new(),
            content: "b".into(),
            active_form: "Do b".into(),
            status: TodoStatus::Pending,
        },
    ];
    assign_todo_ids(&mut items, &old);
    // 同 content 沿用旧 id；新项生成非空且互不相同的新 id。
    assert_eq!(items[0].id, "todo-old");
    assert!(!items[1].id.is_empty());
    assert_ne!(items[1].id, items[0].id);
}

#[test]
fn assign_ids_dedupes_repeated_content() {
    // 新列表含重复 content：仅首项沿用旧 id，其余生成新 uuid，保证 id 不重复。
    let old = vec![TodoItem {
        id: "todo-old".into(),
        content: "a".into(),
        active_form: "Do a".into(),
        status: TodoStatus::Pending,
    }];
    let mk = || TodoItem {
        id: String::new(),
        content: "a".into(),
        active_form: "Do a".into(),
        status: TodoStatus::Pending,
    };
    let mut items = vec![mk(), mk(), mk()];
    assign_todo_ids(&mut items, &old);
    assert_eq!(items[0].id, "todo-old");
    assert_ne!(items[1].id, items[0].id);
    assert_ne!(items[2].id, items[0].id);
    assert_ne!(items[1].id, items[2].id);
}

#[tokio::test]
async fn execute_persists_and_returns_old_and_new() -> Result<(), String> {
    // 注入临时目录持久化路径，避免污染真实数据目录。
    let dir = tmpdir("persist");
    let store = dir.join("todos.json");
    let tool = TodoWrite::new(store.clone());

    let first = json!({
        "todos": [
            { "content": "a", "activeForm": "Do a", "status": "in_progress" },
            { "content": "b", "activeForm": "Do b", "status": "pending" },
        ]
    });
    let out = run(&tool, first).await?;
    assert_eq!(out["newTodos"].as_array().map(std::vec::Vec::len), Some(2));
    assert_eq!(out["oldTodos"].as_array().map(std::vec::Vec::len), Some(0));
    assert!(store.exists());
    // 每个待办项均携带后端分配的非空 id（前端按 todo id 分组消息流）。
    let ids: Vec<&str> = out["newTodos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap_or_default())
        .collect();
    assert!(ids.iter().all(|id| !id.is_empty()));
    assert_ne!(ids[0], ids[1]);
    let id_a = ids[0].to_string();

    let second = json!({
        "todos": [
            { "content": "a", "activeForm": "Do a", "status": "completed" },
            { "content": "b", "activeForm": "Do b", "status": "completed" },
        ]
    });
    let out2 = run(&tool, second).await?;
    assert_eq!(out2["oldTodos"].as_array().map(std::vec::Vec::len), Some(2));
    // 同 content 的项跨更新沿用同一 id。
    assert_eq!(
        out2["newTodos"][0]["id"].as_str(),
        Some(id_a.as_str()),
        "same content should reuse the old todo id"
    );
    // 全部完成 → 清空持久化。
    let persisted: Vec<TodoItem> =
        serde_json::from_str(&std::fs::read_to_string(&store).unwrap()).unwrap();
    assert!(persisted.is_empty());

    Ok(())
}

#[tokio::test]
async fn execute_validates_todos() {
    let dir = tmpdir("empty");
    let tool = TodoWrite::new(dir.join("todos.json"));
    let err = run(&tool, json!({ "todos": [] })).await.unwrap_err();
    assert_eq!(err, "todos must not be empty");
}
