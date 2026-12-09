//! `dsl` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use crate::orchestration::model::{
    Edge, Node, NodeType, OrchestrationGraph, OrchestrationSession, SessionStatus, UsageStats,
};
use std::collections::HashMap;

fn fixture_session() -> OrchestrationSession {
    OrchestrationSession {
        id: "sess-1".to_string(),
        name: "冒烟编排".to_string(),
        description: Some("DSL 测试".to_string()),
        workspace_path: "C:\\tmp\\ws".to_string(),
        graph: OrchestrationGraph {
            version: 1,
            nodes: vec![Node {
                id: "start".to_string(),
                node_type: NodeType::Start,
                label: "开始".to_string(),
                config: Some(serde_json::json!({ "content": "你好" })),
                position: super::super::model::Position { x: 0.0, y: 0.0 },
                metadata: None,
                parent_id: None,
            }],
            edges: vec![Edge {
                id: "e1".to_string(),
                source: "start".to_string(),
                target: "end".to_string(),
                label: None,
                source_port: Some("content".to_string()),
                target_port: None,
                is_back_edge: None,
            }],
            environment_variables: vec![super::super::model::EnvVar {
                name: "api_base".to_string(),
                value: serde_json::json!("http://127.0.0.1"),
            }],
        },
        status: SessionStatus::Completed,
        created_at: "2026-09-15T00:00:00+00:00".to_string(),
        updated_at: "2026-09-15T00:00:00+00:00".to_string(),
        total_usage: UsageStats::default(),
        publish: None,
        conversation_variables: HashMap::new(),
    }
}

#[test]
fn export_yaml_roundtrip_preserves_graph() {
    let session = fixture_session();
    let yaml = to_yaml(&export_document(&session)).unwrap();
    // 定义态字段不进 DSL。
    assert!(!yaml.contains("workspace_path"), "运行态字段不得导出");
    assert!(
        !yaml.contains("conversation_variables"),
        "运行态变量不得导出"
    );
    assert!(yaml.contains("api_base"), "环境变量须随图导出");

    let doc = parse_document(&yaml).unwrap();
    assert_eq!(doc.kind, DSL_KIND);
    assert_eq!(doc.app.name, "冒烟编排");
    assert_eq!(doc.app.description.as_deref(), Some("DSL 测试"));
    // 整体对象相等断言（JSON 序列化口径）：图 roundtrip 无损。
    assert_eq!(
        serde_json::to_value(&doc.graph).unwrap(),
        serde_json::to_value(&session.graph).unwrap()
    );
}

#[test]
fn parse_rejects_wrong_kind_and_newer_version() {
    assert!(
        parse_document("kind: other\nversion: \"1.0\"\napp: {name: x}\ngraph: {}")
            .unwrap_err()
            .contains("非 ava-orchestration")
    );
    assert!(
        parse_document("kind: ava-orchestration\nversion: \"9.0\"\napp: {name: x}\ngraph: {}")
            .unwrap_err()
            .contains("版本过新")
    );
    assert!(
        parse_document("kind: ava-orchestration\nversion: \"abc\"\napp: {name: x}\ngraph: {}")
            .unwrap_err()
            .contains("版本号非法")
    );
    // 更旧/同主版本可导入。
    assert!(
        parse_document("kind: ava-orchestration\nversion: \"0.9\"\napp: {name: x}\ngraph: {}")
            .is_ok()
    );
}

#[test]
fn parse_rejects_malformed_yaml() {
    assert!(parse_document("not: [valid: yaml")
        .unwrap_err()
        .contains("DSL 解析失败"));
}
