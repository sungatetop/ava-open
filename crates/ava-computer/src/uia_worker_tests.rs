//! `uia_worker` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn entry() -> RefEntry {
    RefEntry {
        automation_id: Some("num7Button".into()),
        path: None,
        name: "七".into(),
        control_type: "Button".into(),
        pid: 4242,
        window_title: "计算器".into(),
        bbox: Some([10, 20, 30, 40]),
    }
}

#[test]
fn stale_message_mentions_automation_id_and_guidance() {
    let message = stale_message(&entry());
    assert!(message.contains("num7Button"), "message: {message}");
    assert!(message.contains("call UiSnapshot again"), "message: {message}");
}
