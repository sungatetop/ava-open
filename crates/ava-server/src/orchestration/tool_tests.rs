//! `tool` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use crate::orchestration::model::{PublishInfo, SessionStatus, SessionSummary, UsageStats};

#[test]
fn published_entry_maps_summary_fields() {
    let mut s = SessionSummary {
        id: "o1".into(),
        name: "图像点评".into(),
        description: Some("对输入图片做点评".into()),
        status: SessionStatus::Idle,
        node_count: 2,
        edge_count: 1,
        created_at: "t0".into(),
        updated_at: "t1".into(),
        agent_node_count: 1,
        total_usage: UsageStats::default(),
        publish: Some(PublishInfo {
            version: 3,
            published_at: "2026-09-14T00:00:00Z".into(),
            input_schema: Vec::new(),
            note: None,
        }),
    };
    let entry = published_entry(&s);
    assert_eq!(entry["id"], json!("o1"));
    assert_eq!(entry["description"], json!("对输入图片做点评"));
    assert_eq!(entry["version"], json!(3));

    // 未发布：version/published_at/input_schema 均为 null。
    s.publish = None;
    let entry = published_entry(&s);
    assert!(entry["version"].is_null());
    assert!(entry["input_schema"].is_null());
}
