//! `discovery` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::json;

#[test]
fn v2_item_parsed_and_filtered() {
    let item = json!({"path": "workflows/text2image.json", "size": 123, "type": "file"});
    let workflow = instance_workflow_from_v2(&item).unwrap();
    assert_eq!(workflow.path, "workflows/text2image.json");
    assert_eq!(workflow.name, "text2image.json");
    assert_eq!(workflow.size, Some(123));
    assert!(
        instance_workflow_from_v2(&json!({"path": "workflows", "type": "directory"})).is_none()
    );
    assert!(instance_workflow_from_v2(
        &json!({"path": "workflows/.index.json", "type": "file"})
    )
    .is_none());
}

#[test]
fn v1_item_gets_workflows_prefix() {
    let item = json!({"path": "text2image.json", "size": 5});
    let workflow = instance_workflow_from_v1(&item).unwrap();
    assert_eq!(workflow.path, "workflows/text2image.json");
    assert_eq!(workflow.name, "text2image.json");
}
