//! `service` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use serial_test::serial;
use std::fs;

fn temp_workspace(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ava_workflow_service_{}_{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap_or_else(|_| panic!("mkdir {name}"));
    dir
}

#[test]
#[serial]
fn named_workflows_round_trip() {
    let ws = temp_workspace("named");
    let dir = named_dir(&ws);
    fs::create_dir_all(&dir).unwrap_or_else(|_| panic!("mkdir named"));
    let program = serde_json::json!({
        "name": "code-review",
        "description": "评审",
        "steps": [],
    });
    fs::write(
        dir.join("code-review.json"),
        serde_json::to_string(&program).unwrap_or_default(),
    )
    .unwrap_or_else(|_| panic!("write"));
    fs::write(dir.join("not-json.json"), "???").unwrap_or_else(|_| panic!("write"));

    // 非法文件被跳过，合法文件可列出并加载。
    let named = WorkflowService::list_named(&ws);
    assert_eq!(named.len(), 1);
    assert_eq!(named[0].name, "code-review");
    assert_eq!(named[0].description.as_deref(), Some("评审"));
    let loaded = WorkflowService::load_named(&ws, "code-review").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(loaded.name, "code-review");
    assert!(WorkflowService::load_named(&ws, "../escape").is_err());
    assert!(WorkflowService::load_named(&ws, "missing").is_err());

    let _ = fs::remove_dir_all(&ws);
}

fn sample_program(name: &str, description: Option<&str>) -> WorkflowProgram {
    serde_json::from_value(serde_json::json!({
        "name": name,
        "description": description,
        "steps": [{ "kind": "log", "message": "hi" }],
    }))
    .unwrap_or_else(|_| unreachable!())
}

#[test]
#[serial]
fn save_named_round_trip_overwrite_and_rejections() {
    let ws = temp_workspace("save");

    // 保存 → 按 name 落盘 → load_named 回读相等（目录自动创建）。
    let path = WorkflowService::save_named(&ws, &sample_program("code-review", Some("评审")))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(path, named_dir(&ws).join("code-review.json"));
    let loaded = WorkflowService::load_named(&ws, "code-review").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(loaded, sample_program("code-review", Some("评审")));

    // 同名覆盖（更新语义）。
    WorkflowService::save_named(&ws, &sample_program("code-review", Some("评审 v2")))
        .unwrap_or_else(|e| panic!("{e}"));
    let updated = WorkflowService::load_named(&ws, "code-review").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(updated.description.as_deref(), Some("评审 v2"));

    // 非法名称拒绝（路径逃逸），语义非法（重复步骤 id）拒绝。
    let escape = sample_program("../escape", None);
    assert!(WorkflowService::save_named(&ws, &escape).is_err());
    let duplicated = WorkflowProgram {
        steps: vec![
            serde_json::from_value(serde_json::json!({
                "kind": "agent", "id": "dup", "prompt": "a"
            }))
            .unwrap_or_else(|_| unreachable!()),
            serde_json::from_value(serde_json::json!({
                "kind": "agent", "id": "dup", "prompt": "b"
            }))
            .unwrap_or_else(|_| unreachable!()),
        ],
        ..sample_program("dup-ids", None)
    };
    assert!(WorkflowService::save_named(&ws, &duplicated).is_err());
    assert!(!named_dir(&ws).join("dup-ids.json").exists());

    let _ = fs::remove_dir_all(&ws);
}
