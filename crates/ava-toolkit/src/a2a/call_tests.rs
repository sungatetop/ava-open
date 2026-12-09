//! call 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use serde_json::json;
use serde_json::Value;

use ava_a2a::{Artifact, Part, Task};

use super::{artifacts_field, resume_args, skill_arg};

/// 完整续发三元组（context_id + decision_request_id + decision）。
#[test]
fn resume_args_parses_full_triplet() {
    let args = json!({
        "instance_id": "inst-1",
        "message": "continue",
        "context_id": "ctx-9",
        "decision_request_id": "call-9",
        "decision": "approve"
    });

    assert_eq!(
        resume_args(&args).unwrap(),
        Some(("ctx-9".to_string(), "call-9".to_string(), "approve".to_string()))
    );
}

/// 未提供 decision_request_id：None（新任务，现行为）。
#[test]
fn resume_args_none_without_request_id() {
    let args = json!({ "instance_id": "inst-1", "message": "hi" });

    assert_eq!(resume_args(&args).unwrap(), None);
}

/// 提供了 decision_request_id 但缺 decision / context_id：拒绝执行。
#[test]
fn resume_args_rejects_incomplete_resume() {
    let missing_decision = json!({ "decision_request_id": "call-9", "context_id": "ctx-9" });
    assert!(resume_args(&missing_decision).is_err());

    let missing_context = json!({ "decision_request_id": "call-9", "decision": "deny" });
    assert!(resume_args(&missing_context).is_err());
}

// —— 阶段 5：Artifact 交换（工具结果结构化产物字段）——

fn artifact(id: &str, name: &str, text: &str) -> Artifact {
    Artifact {
        artifact_id: id.to_string(),
        name: name.to_string(),
        description: String::new(),
        parts: vec![Part::text(text.to_string())],
        metadata: None.into(),
        extensions: Vec::new(),
        ..Default::default()
    }
}

/// 产物字段：`[{artifact_id, name, text}]`（text 为产物 text part 拼接）；
/// 无产物为空数组（调用方据此省略字段）。
#[test]
fn artifacts_field_maps_structured_payload() {
    let mut task = Task::default();
    task.add_artifact(artifact("a2a-t-0", "report.md", "docs/report.md（/ws/docs/report.md）"));
    task.add_artifact(artifact("a2a-t-final", "final-response", "已完成"));

    let artifacts = artifacts_field(&task);
    assert_eq!(artifacts.len(), 2);
    assert_eq!(
        artifacts[0],
        json!({
            "artifact_id": "a2a-t-0",
            "name": "report.md",
            "text": "docs/report.md（/ws/docs/report.md）"
        })
    );
    assert_eq!(artifacts[1]["name"], Value::from("final-response"));

    assert!(artifacts_field(&Task::default()).is_empty());
}

// —— 阶段 6 P1：skills 路由（发送侧参数提取）——

/// `skill` 参数提取：缺省 / 空白 → None（不路由）；有值（含 trim）→ Some。
#[test]
fn skill_arg_extracts_optional_routing_target() {
    assert_eq!(skill_arg(&json!({})), None);
    assert_eq!(skill_arg(&json!({ "skill": "  " })), None);
    assert_eq!(
        skill_arg(&json!({ "skill": " pdf-export " })),
        Some("pdf-export".to_string())
    );
}
