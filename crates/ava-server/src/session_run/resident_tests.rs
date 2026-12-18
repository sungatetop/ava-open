//! `resident` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::sync::Arc;

use ava_providers::InputContentBlock;

use crate::session_run::TurnOverrides;

use super::SessionResident;

/// 常驻 driver 骨架：`new` 构造（宿主弱引用缺省）+ `deliver` 投递入口可调用。
#[test]
fn resident_construct_and_deliver_smoke() {
    let inbox = Arc::new(crate::steering::SteeringQueue::new());
    let resident =
        SessionResident::new(Arc::clone(&inbox), "s1".to_string(), std::sync::Weak::new());
    // 投递：真实 inbox 投递（next-turn 分区），返回条目 id 且可被消费。
    let item_id = resident.deliver(crate::session_run::RunInput::default());
    assert!(!item_id.is_empty());
    let messages = inbox.take_follow_up();
    assert_eq!(messages.len(), 1);
    // 返回即出队：二次消费为空。
    assert!(inbox.take_follow_up().is_empty());
}

/// 完整 `RunInput` 投递字段保留：非 content 覆盖字段随条目暂存侧表，
/// 拉取后按 id 合并重建完整输入。
#[test]
fn deliver_preserves_run_input_overrides() {
    let inbox = Arc::new(crate::steering::SteeringQueue::new());
    let resident =
        SessionResident::new(Arc::clone(&inbox), "s1".to_string(), std::sync::Weak::new());
    // 投递一条携带覆盖字段的完整输入。
    let input = crate::session_run::RunInput {
        content: vec![InputContentBlock::Text { text: "hi".into() }],
        queue_id: None,
        meta_contexts: vec!["meta".into()],
        model: Some("provider:model".into()),
        reasoning_effort: Some(ava_providers::ReasoningEffort::High),
        agent_prompt: Some("agent".into()),
        source: crate::session_run::RunSource::Meta,
        goal_round: None,
        temperature: Some(0.7),
        max_output_tokens: Some(4096),
        tool_allowlist: Some(vec!["Read".into()]),
        blocked_tools: vec!["Write".into()],
        mcp_servers: Some(vec!["srv".into()]),
        output_tool: Some(serde_json::json!({"type":"object"})),
        tool_search_mode: crate::assembly::ToolSearchMode::Off,
        force: true,
    };
    let item_id = resident.deliver(input);
    // content 进 follow-up 分区主输入。
    let messages = inbox.take_follow_up();
    assert_eq!(messages.len(), 1);
    // 覆盖字段暂存侧表，可按条目 id 取走重建。
    let overrides = resident.take_run_overrides_for_test(&item_id);
    let overrides = overrides.expect("覆盖字段应随条目暂存");
    let rebuilt = overrides.apply(crate::session_run::RunInput::default());
    assert_eq!(rebuilt.model.as_deref(), Some("provider:model"));
    assert_eq!(rebuilt.source, crate::session_run::RunSource::Meta);
    assert_eq!(rebuilt.temperature, Some(0.7));
    assert_eq!(rebuilt.max_output_tokens, Some(4096));
    assert_eq!(rebuilt.tool_allowlist, Some(vec!["Read".to_string()]));
    assert_eq!(rebuilt.blocked_tools, vec!["Write".to_string()]);
    assert!(rebuilt.force);
    // take-once：二次取走为空。
    assert!(resident.take_run_overrides_for_test(&item_id).is_none());
}

/// 测试辅助：暴露 `TurnOverrides` 合并与侧表取走（生产装配端口内部消费，
/// 测试经此验证字段保留语义）。
trait SessionResidentOperation {
    fn take_run_overrides_for_test(&self, id: &str) -> Option<TurnOverrides>;
}

impl SessionResidentOperation for SessionResident {
    fn take_run_overrides_for_test(&self, id: &str) -> Option<TurnOverrides> {
        self.overrides
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id)
    }
}

/// driver 存活探测（诊断 D2）：宿主释放 → 外层循环 upgrade 失败立即收口，
/// `is_dead` 置位；宿主 `ensure_resident` 据此自愈重建。
#[tokio::test]
async fn spawn_drive_without_host_exits_and_is_dead_detects() {
    let resident = Arc::new(SessionResident::new(
        Arc::new(crate::steering::SteeringQueue::new()),
        "s1".to_string(),
        std::sync::Weak::new(),
    ));
    // 尚未 spawn（None）视为存活——`ensure_resident` 构造后立即 spawn。
    assert!(!resident.is_dead(), "未 spawn 的 resident 不应判定为死亡");
    resident.spawn_drive();
    // 无宿主 → upgrade 失败 → 外层循环立即收口并置 is_dead。
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    while !resident.is_dead() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "宿主释放后 driver 应立即收口并置 is_dead"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}
