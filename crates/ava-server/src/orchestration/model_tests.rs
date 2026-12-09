//! `model` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;

#[test]
fn creative_task_of_roundtrip() {
    let pairs = [
        (NodeType::TextToImage, CreativeTaskType::TextToImage),
        (
            NodeType::TextImageToImage,
            CreativeTaskType::TextImageToImage,
        ),
        (NodeType::ImageEdit, CreativeTaskType::ImageEdit),
        (NodeType::TextToVideo, CreativeTaskType::TextToVideo),
        (
            NodeType::TextImageToVideo,
            CreativeTaskType::TextImageToVideo,
        ),
        (
            NodeType::ReferenceToVideo,
            CreativeTaskType::ReferenceToVideo,
        ),
        (NodeType::VideoEdit, CreativeTaskType::VideoEdit),
        (NodeType::VoiceClone, CreativeTaskType::VoiceClone),
        (NodeType::TextToSpeech, CreativeTaskType::TextToSpeech),
        (NodeType::MusicGeneration, CreativeTaskType::MusicGeneration),
        (NodeType::SpeechToText, CreativeTaskType::SpeechToText),
        (NodeType::TextProcess, CreativeTaskType::TextProcess),
    ];
    for (node, task) in pairs {
        assert_eq!(creative_task_of(&node), Some(task));
        // serde 名一致：NodeType 序列化结果可直接作任务类型 defaults key。
        assert_eq!(
            serde_json::to_string(&node).unwrap(),
            serde_json::to_string(&task).unwrap()
        );
    }
    // 非生成节点不映射。
    assert_eq!(creative_task_of(&NodeType::Start), None);
    assert_eq!(creative_task_of(&NodeType::Llm), None);
}

#[test]
fn error_policy_parses_from_config_top_level() {
    let node = Node {
        id: "agent1".into(),
        node_type: NodeType::Agent,
        label: "A".into(),
        config: Some(serde_json::json!({
            "prompt": "p",
            "error_strategy": "fail-branch",
            "retry_config": { "retry_enabled": true, "max_retries": 2, "retry_interval": 500 }
        })),
        position: Position { x: 0.0, y: 0.0 },
        metadata: None,
        parent_id: None,
    };
    let policy = node.error_policy();
    assert_eq!(policy.error_strategy, Some(ErrorStrategy::FailBranch));
    assert_eq!(policy.max_attempts(), 3);
    assert_eq!(
        policy.retry_interval(),
        std::time::Duration::from_millis(500)
    );
}

#[test]
fn error_policy_defaults_keep_legacy_graphs() {
    let node = Node {
        id: "agent1".into(),
        node_type: NodeType::Agent,
        label: "A".into(),
        config: Some(serde_json::json!({ "prompt": "p" })),
        position: Position { x: 0.0, y: 0.0 },
        metadata: None,
        parent_id: None,
    };
    let policy = node.error_policy();
    assert_eq!(policy.error_strategy, None);
    assert_eq!(policy.max_attempts(), 1);
    assert_eq!(policy.retry_interval(), std::time::Duration::ZERO);
    assert_eq!(policy.default_output(), serde_json::json!({}));
}

#[test]
fn error_policy_default_output_builds_object() {
    let policy: ErrorPolicy = serde_json::from_value(serde_json::json!({
        "error_strategy": "default-value",
        "default_value": [
            { "key": "text", "type": "string", "value": "默认文本" },
            { "key": "score", "type": "number" }
        ]
    }))
    .unwrap();
    assert_eq!(
        policy.default_output(),
        serde_json::json!({ "text": "默认文本", "score": "" })
    );
}

#[test]
fn error_policy_retry_clamped() {
    let policy: ErrorPolicy = serde_json::from_value(serde_json::json!({
        "retry_config": { "retry_enabled": true, "max_retries": 100, "retry_interval": 999_999 }
    }))
    .unwrap();
    assert_eq!(policy.max_attempts(), 11);
    assert_eq!(
        policy.retry_interval(),
        std::time::Duration::from_millis(60_000)
    );
}

#[test]
fn agent_metadata_ports_match_design() {
    let meta = NodeType::Agent.default_metadata();
    assert_eq!(meta.inputs.len(), 7);
    let names: Vec<&str> = meta.inputs.iter().map(|p| p.name.as_str()).collect();
    for expected in [
        "prompt",
        "agent_id",
        "model_id",
        "tools",
        "mcp_servers",
        "skills",
        "params",
    ] {
        assert!(names.contains(&expected), "missing {expected}");
    }
    for removed in ["kb_ids", "max_tokens", "temperature"] {
        assert!(!names.contains(&removed), "unexpected port {removed}");
    }
}

#[test]
fn all_ports_have_priority() {
    for nt in [
        NodeType::Start,
        NodeType::Agent,
        NodeType::Router,
        NodeType::Join,
        NodeType::End,
        NodeType::KnowledgeBase,
        NodeType::TextInput,
        NodeType::TextAssign,
        NodeType::Image,
        NodeType::File,
        NodeType::Assign,
        NodeType::Aggregator,
        NodeType::Loop,
        NodeType::SemanticRouter,
        NodeType::Http,
        NodeType::Error,
    ] {
        let meta = nt.default_metadata();
        for p in meta.inputs.iter().chain(meta.outputs.iter()) {
            assert!(p.priority.is_some(), "{nt:?}.{} missing priority", p.name);
        }
    }
}

#[test]
fn string_list_serialization() {
    assert_eq!(
        serde_json::to_string(&PortDataType::StringList).unwrap(),
        "\"string[]\""
    );
}

#[test]
fn usage_stats_extract_and_add() {
    let v = serde_json::json!({"prompt_tokens": 100, "completion_tokens": 50, "total_tokens": 150});
    let mut a = UsageStats::from_value(&v).expect("nonzero");
    assert_eq!(a.prompt_tokens, 100);
    let b = UsageStats {
        prompt_tokens: 1,
        completion_tokens: 1,
        total_tokens: 2,
    };
    a.add(&b);
    assert_eq!(a.total_tokens, 152);
    assert!(UsageStats::from_value(&serde_json::json!({})).is_none());
}

#[test]
fn session_backward_compat_without_total_usage() {
    let old = r#"{"id":"t","name":"n","workspace_path":"/tmp","graph":{"nodes":[],"edges":[]},"status":"idle","created_at":"2026-01-01","updated_at":"2026-01-01"}"#;
    let s: OrchestrationSession = serde_json::from_str(old).expect("deserialize");
    assert_eq!(s.total_usage, UsageStats::default());
}

#[test]
fn graph_progress_serializes_camel_case() {
    let p = GraphProgress {
        session_id: "s1".into(),
        phase: GraphPhase::Progress,
        status: SessionStatus::Running,
        total_nodes: 5,
        completed_nodes: 2,
        failed_nodes: 0,
        current_node_id: Some("n3".into()),
        message: None,
    };
    let json = serde_json::to_string(&p).unwrap();
    assert!(json.contains("\"sessionId\""));
    assert!(json.contains("\"totalNodes\""));
}

#[test]
fn structured_outputs_merges_declared_fields() {
    let mut st = RunState::default();
    st.node_outputs.insert(
        "agent_1".into(),
        serde_json::json!({
            "text": "原文",
            "usage": {"total_tokens": 10},
            "structured": {"title": "标题", "score": 0.9}
        }),
    );
    st.node_outputs.insert(
        "llm_1".into(),
        serde_json::json!({
            "text": "{}",
            "structured": {"summary": "摘要"}
        }),
    );
    st.node_outputs
        .insert("start".into(), serde_json::json!({"content": "无声明节点"}));
    assert_eq!(
        st.structured_outputs(),
        serde_json::json!({"title": "标题", "score": 0.9, "summary": "摘要"})
            .as_object()
            .expect("object")
            .clone()
    );
}

#[test]
fn structured_outputs_empty_without_declarations() {
    let mut st = RunState::default();
    st.node_outputs
        .insert("start".into(), serde_json::json!({"content": "x"}));
    assert!(st.structured_outputs().is_empty());
}
