//! `feishu_typing` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn request_urls_and_body_match_open_api() {
    assert_eq!(
        add_reaction_url("om_123"),
        "https://open.feishu.cn/open-apis/im/v1/messages/om_123/reactions"
    );
    assert_eq!(
        remove_reaction_url("om_123", "re_456"),
        "https://open.feishu.cn/open-apis/im/v1/messages/om_123/reactions/re_456"
    );
    assert_eq!(
        typing_reaction_body(),
        json!({ "reaction_type": { "emoji_type": "Typing" } })
    );
}

#[test]
fn begin_add_proceeds_once_then_skips() {
    let registry = TypingReactionRegistry::new();
    assert_eq!(registry.begin_add("u1", "om_1"), AddDecision::Proceed);
    // 同目标重复 add（含并发场景）：占位已登记 → 跳过。
    assert_eq!(registry.begin_add("u1", "om_2"), AddDecision::Skip);
    // 不同目标互不影响。
    assert_eq!(registry.begin_add("u2", "om_3"), AddDecision::Proceed);
}

#[test]
fn complete_add_records_reaction_id_for_removal() {
    let registry = TypingReactionRegistry::new();
    registry.begin_add("u1", "om_1");
    registry.complete_add("u1", "re_9");
    assert_eq!(
        registry.take("u1"),
        Some(TypingState {
            message_id: "om_1".to_string(),
            reaction_id: "re_9".to_string(),
            disabled: false,
        })
    );
    // take 幂等：清条目后无状态。
    assert_eq!(registry.take("u1"), None);
}

#[test]
fn add_failure_circuits_breaker_until_removal() {
    let registry = TypingReactionRegistry::new();
    registry.begin_add("u1", "om_1");
    registry.mark_disabled("u1");
    // 熔断期间 begin_add 仍跳过（条目未清）。
    assert_eq!(registry.begin_add("u1", "om_2"), AddDecision::Skip);
    let state = registry.take("u1").expect("state");
    assert_eq!(
        state,
        TypingState {
            message_id: "om_1".to_string(),
            reaction_id: String::new(),
            disabled: true,
        }
    );
    // remove 后条目清空：下回合恢复放行。
    assert_eq!(registry.begin_add("u1", "om_3"), AddDecision::Proceed);
}

#[test]
fn complete_and_disable_ignore_unknown_targets() {
    let registry = TypingReactionRegistry::new();
    registry.complete_add("ghost", "re_1");
    registry.mark_disabled("ghost");
    assert_eq!(registry.take("ghost"), None);
}
