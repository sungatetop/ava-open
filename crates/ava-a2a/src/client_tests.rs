//! client 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use a2a_rs::{A2AError, Message, Part, Role, Task, TaskState, TaskStatus};

use super::{
    attach_artifacts, drain_artifacts, input_required_prompt, outbound_metadata, with_metadata,
    with_skill_metadata, A2aReply,
};
use crate::{StreamEvent, StreamItem, TaskArtifactUpdateEvent, TaskStatusUpdateEvent};

/// metadata.sender 序列化：带 sender 时写入 `{instance_id, name}`（阶段 3 发送侧身份）。
#[test]
fn outbound_metadata_writes_sender() {
    let metadata = outbound_metadata(Some(("inst-alpha", "Alpha")), None).unwrap();

    let json = serde_json::to_value(&metadata).unwrap();
    let sender = json
        .get("sender")
        .unwrap_or_else(|| panic!("expected metadata.sender, got {json}"));
    assert_eq!(sender.get("instance_id").and_then(|v| v.as_str()), Some("inst-alpha"));
    assert_eq!(sender.get("name").and_then(|v| v.as_str()), Some("Alpha"));
    assert!(json.get("a2a_reply").is_none(), "无裁决时不得写 a2a_reply");
}

/// 续发裁决序列化：a2a_reply 携带 request_id/decision（阶段 4），可与 sender 并存。
#[test]
fn outbound_metadata_writes_a2a_reply_alongside_sender() {
    let reply = A2aReply {
        request_id: "call-1".to_string(),
        decision: "approve".to_string(),
    };
    let metadata = outbound_metadata(Some(("inst-alpha", "Alpha")), Some(&reply)).unwrap();

    let json = serde_json::to_value(&metadata).unwrap();
    let written = json
        .get("a2a_reply")
        .unwrap_or_else(|| panic!("expected metadata.a2a_reply, got {json}"));
    assert_eq!(written.get("request_id").and_then(|v| v.as_str()), Some("call-1"));
    assert_eq!(written.get("decision").and_then(|v| v.as_str()), Some("approve"));
    assert!(json.get("sender").is_some(), "身份与裁决可同帧携带");
}

/// 两者皆缺省：不带 metadata（fail-open 对称）。
#[test]
fn outbound_metadata_absent_when_nothing_to_attach() {
    assert!(outbound_metadata(None, None).is_none());
}

/// InputRequired 识别：状态 + 追问文本 + a2a_input 载荷齐全时返回追问。
#[test]
fn input_required_prompt_parses_suspended_task() {
    let metadata: buffa_types::google::protobuf::Struct = serde_json::from_value(
        serde_json::json!({ "a2a_input": { "request_id": "call-9", "kind": "approval" } }),
    )
    .unwrap();
    let message = Message::builder()
        .role(Role::Agent)
        .message_id("m-q".to_string())
        .parts(vec![Part::text("需要审批调用工具「Bash」".to_string())])
        .metadata(metadata)
        .build();
    let task = Task {
        id: "task-1".to_string(),
        context_id: "ctx-1".to_string(),
        status: TaskStatus::new(TaskState::InputRequired, Some(message)).into(),
        ..Default::default()
    };

    let prompt = input_required_prompt(&task).unwrap();
    assert_eq!(prompt.task_id, "task-1");
    assert_eq!(prompt.context_id, "ctx-1");
    assert_eq!(prompt.request_id, "call-9");
    assert_eq!(prompt.kind, "approval");
    assert_eq!(prompt.question, "需要审批调用工具「Bash」");
}

/// 终态任务 / 缺 a2a_input 载荷：不识别为追问。
#[test]
fn input_required_prompt_ignores_terminal_or_bare_tasks() {
    let completed = Task {
        status: TaskStatus::new(TaskState::Completed, None).into(),
        ..Default::default()
    };
    assert!(input_required_prompt(&completed).is_none());

    let message = Message::user_text("需要确认".to_string(), "m-2".to_string());
    let suspended_without_input = Task {
        status: TaskStatus::new(TaskState::InputRequired, Some(message)).into(),
        ..Default::default()
    };
    assert!(input_required_prompt(&suspended_without_input).is_none());
}

// —— 阶段 5：Artifact 交换（发送侧订阅流累计 / 终态拼装）——

fn artifact(id: &str, name: &str, text: &str) -> crate::Artifact {
    crate::Artifact {
        artifact_id: id.to_string(),
        name: name.to_string(),
        description: String::new(),
        parts: vec![Part::text(text.to_string())],
        metadata: None.into(),
        extensions: Vec::new(),
        ..Default::default()
    }
}

fn artifact_update(a: crate::Artifact) -> Result<StreamEvent, A2AError> {
    Ok(StreamEvent::untagged(StreamItem::ArtifactUpdate(
        TaskArtifactUpdateEvent {
            task_id: "task-1".to_string(),
            context_id: "ctx-1".to_string(),
            kind: "artifact-update".to_string(),
            append: None,
            last_chunk: Some(true),
            metadata: None,
            artifact: a,
        },
    )))
}

/// 订阅流消费：`artifact_update` 进累计表（同 `artifact_id` 重发以最新为准、
/// 首现顺序保持），`task` / `status_update` 事件忽略。
#[tokio::test]
async fn drain_artifacts_collects_updates_and_ignores_other_events() {
    let items: Vec<Result<StreamEvent, A2AError>> = vec![
        Ok(StreamEvent::untagged(StreamItem::Task(Task::default()))),
        artifact_update(artifact("a1", "report.md", "v1")),
        Ok(StreamEvent::untagged(StreamItem::StatusUpdate(
            TaskStatusUpdateEvent {
                task_id: "task-1".to_string(),
                context_id: "ctx-1".to_string(),
                kind: "status-update".to_string(),
                status: TaskStatus::new(TaskState::Working, None),
                metadata: None,
            },
        ))),
        artifact_update(artifact("a2", "final-response", "done")),
        artifact_update(artifact("a1", "report.md", "v2")),
    ];
    let collected = drain_artifacts(futures_util::stream::iter(items), std::time::Duration::from_secs(1))
        .await;

    assert_eq!(collected.len(), 2, "task/status 事件不入累计表");
    assert_eq!(collected[0].artifact_id, "a1");
    assert_eq!(collected[0].parts[0].get_text(), Some("v2"), "同 id 以最新为准");
    assert_eq!(collected[1].artifact_id, "a2");
}

/// 终态任务拼装：按 `artifact_id` 去重（服务端已携带的不覆盖），其余按序附加。
#[test]
fn attach_artifacts_merges_by_id_without_duplicates() {
    let mut task = Task::default();
    task.add_artifact(artifact("a1", "report.md", "服务端已有"));

    attach_artifacts(
        &mut task,
        vec![
            artifact("a1", "report.md", "客户端重发"),
            artifact("a2", "final-response", "done"),
        ],
    );

    assert_eq!(task.artifacts.len(), 2);
    assert_eq!(task.artifacts[0].parts[0].get_text(), Some("服务端已有"));
    assert_eq!(task.artifacts[1].artifact_id, "a2");
}

// —— 阶段 6 P1：skills 路由（出站 metadata 预置 + 合并语义）——

/// 读取消息 metadata 的 JSON 视图（未设置返回空对象）。
fn metadata_json(message: &Message) -> serde_json::Value {
    message
        .metadata
        .as_option()
        .and_then(|m| serde_json::to_value(m).ok())
        .unwrap_or(serde_json::Value::Null)
}

/// `with_skill_metadata`：`skill`（trim 后）写入 `metadata.skill`；空白不写。
#[test]
fn with_skill_metadata_sets_routing_key() {
    let routed = with_skill_metadata(Message::user_text("hi".to_string(), "m-1".to_string()), "review");
    assert_eq!(metadata_json(&routed)["skill"], "review");

    let blank = with_skill_metadata(Message::user_text("hi".to_string(), "m-2".to_string()), "  ");
    assert!(metadata_json(&blank).is_null(), "空白 skill 不写 metadata");
}

/// 发送链路 metadata 合并：预置 `skill` 与出站装配的 `sender` 共存；
/// 无出站装配时预置键原样保留（合并而非覆盖）。
#[test]
fn with_metadata_merges_preserving_caller_keys() {
    let message = with_skill_metadata(
        Message::user_text("hi".to_string(), "m-3".to_string()),
        "review",
    );

    let merged = with_metadata(message, outbound_metadata(Some(("inst-1", "实例一")), None));
    let json = metadata_json(&merged);
    assert_eq!(json["skill"], "review");
    assert_eq!(json["sender"]["instance_id"], "inst-1");
    assert_eq!(json["sender"]["name"], "实例一");

    let untouched = with_skill_metadata(
        Message::user_text("hi".to_string(), "m-4".to_string()),
        "review",
    );
    assert_eq!(metadata_json(&untouched)["skill"], "review");
}
