//! `formation` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::{
    batch_plan, build_prompt, clamp_count, parse_members, strip_markdown_fence, timeout_for,
    GeneratedMember, MAX_COUNT,
};
use crate::agent_team::model::{MemberRole, TeamMode};
use std::time::Duration;

// ===== timeout_for =====

#[test]
fn timeout_scales_with_count() {
    assert_eq!(timeout_for(3), Duration::from_secs(150));
    assert_eq!(timeout_for(4), Duration::from_secs(180));
    assert_eq!(timeout_for(1), Duration::from_secs(90));
}

// ===== batch_plan =====

#[test]
fn batch_plan_splits_at_generation_limit() {
    assert_eq!(batch_plan(3), vec![3]);
    assert_eq!(batch_plan(4), vec![4]);
    assert_eq!(batch_plan(5), vec![4, 1]);
    assert_eq!(batch_plan(8), vec![4, 4]);
    // 每批不超过单次生成上限 4。
    assert!(batch_plan(MAX_COUNT).iter().all(|&b| b <= 4));
}

// ===== clamp_count =====

#[test]
fn clamp_count_defaults_to_three() {
    assert_eq!(clamp_count(None), 3);
}

#[test]
fn clamp_count_caps_at_max() {
    assert_eq!(clamp_count(Some(100)), MAX_COUNT);
    assert_eq!(clamp_count(Some(0)), 1);
    assert_eq!(clamp_count(Some(5)), 5);
}

// ===== strip_markdown_fence =====

#[test]
fn fence_json_block_is_stripped() {
    let raw = "```json\n[{\"name\": \"张三\"}]\n```";
    assert_eq!(strip_markdown_fence(raw), "[{\"name\": \"张三\"}]");
}

#[test]
fn fence_plain_block_is_stripped() {
    let raw = "```\n[{\"name\": \"张三\"}]\n```";
    assert_eq!(strip_markdown_fence(raw), "[{\"name\": \"张三\"}]");
}

#[test]
fn fence_with_surrounding_noise_is_stripped() {
    let raw = "好的，以下是生成结果：\n```json\n[{\"a\": 1}]\n```\n希望有帮助。";
    assert_eq!(strip_markdown_fence(raw), "[{\"a\": 1}]");
}

#[test]
fn no_fence_returns_trimmed() {
    assert_eq!(strip_markdown_fence("  [{\"a\": 1}]  "), "[{\"a\": 1}]");
}

// ===== parse_members =====

#[test]
fn parses_plain_json_array() {
    let raw = r#"[
        {"name": "张三", "agent_type": "planner", "background": "资深架构师"},
        {"name": "李四", "agent_type": "participant", "background": "产品经理"}
    ]"#;
    let members = parse_members(raw).unwrap();
    assert_eq!(
        members,
        vec![
            GeneratedMember {
                name: "张三".into(),
                role: MemberRole::Planner,
                background: "资深架构师".into(),
                agent_type: None,
            },
            GeneratedMember {
                name: "李四".into(),
                role: MemberRole::Participant,
                background: "产品经理".into(),
                agent_type: None,
            },
        ]
    );
}

#[test]
fn parses_fenced_json_and_trims_fields() {
    let raw = "```json\n[{\"name\": \" 王五 \", \"agent_type\": \"Moderator\", \"background\": \" 主持人 \"}]\n```";
    let members = parse_members(raw).unwrap();
    assert_eq!(
        members,
        vec![GeneratedMember {
            name: "王五".into(),
            role: MemberRole::Moderator,
            background: "主持人".into(),
            agent_type: None,
        }]
    );
}

#[test]
fn empty_name_is_rejected() {
    let raw = r#"[{"name": "  ", "agent_type": "planner", "background": "x"}]"#;
    let err = parse_members(raw).unwrap_err();
    assert!(err.contains("name 为空"), "实际错误: {err}");
}

#[test]
fn invalid_agent_type_is_rejected_with_reason() {
    let raw = r#"[{"name": "张三", "agent_type": "boss", "background": "x"}]"#;
    let err = parse_members(raw).unwrap_err();
    assert!(err.contains("agent_type 无效: boss"), "实际错误: {err}");
}

#[test]
fn non_json_output_reports_original_content() {
    let raw = "抱歉，我无法完成该任务。";
    let err = parse_members(raw).unwrap_err();
    assert!(err.contains("解析生成角色失败"), "实际错误: {err}");
    assert!(err.contains("原始内容"), "实际错误: {err}");
    assert!(err.contains("抱歉"), "错误应携带原始内容: {err}");
}

#[test]
fn empty_array_is_rejected() {
    assert!(parse_members("[]").is_err());
}

#[test]
fn oversized_array_is_truncated_to_max() {
    let items: Vec<String> = (0..MAX_COUNT + 5)
        .map(|i| {
            format!(r#"{{"name": "成员{i}", "agent_type": "participant", "background": "b"}}"#)
        })
        .collect();
    let members = parse_members(&format!("[{}]", items.join(","))).unwrap();
    assert_eq!(members.len(), MAX_COUNT);
}

// ===== mode_constraint / build_prompt =====

#[test]
fn debate_constraint_requires_moderator_and_two_participants() {
    let prompt = build_prompt("AI 是否威胁就业", TeamMode::Debate, 3, &[]);
    assert!(prompt.contains("恰好 1 个 'moderator'"), "辩论需主持者约束");
    assert!(
        prompt.contains("至少 2 个 'participant'"),
        "辩论需 2 参与者约束"
    );
    assert!(prompt.contains("AI 是否威胁就业"));
}

#[test]
fn collaboration_constraint_requires_planner() {
    let prompt = build_prompt("重构登录模块", TeamMode::Collaboration, 3, &[]);
    assert!(prompt.contains("恰好 1 个 'planner'"), "协作需规划者约束");
    assert!(
        !prompt.contains("恰好 1 个 'moderator'"),
        "协作无需主持者约束"
    );
}

#[test]
fn brainstorm_constraint_requires_two_participants() {
    let prompt = build_prompt("创意命名", TeamMode::Brainstorm, 3, &[]);
    assert!(prompt.contains("至少 2 个 'participant'"));
    assert!(
        !prompt.contains("恰好 1 个 'planner'"),
        "头脑风暴无需规划者强制约束"
    );
}

#[test]
fn prompt_demands_json_output() {
    let prompt = build_prompt("主题", TeamMode::Meeting, 3, &[]);
    assert!(prompt.contains("JSON 数组"));
    assert!(prompt.contains("'agent_type'"));
}

// ===== build_prompt 续批（已生成成员上下文） =====

#[test]
fn continuation_prompt_lists_existing_members() {
    let existing = vec![
        GeneratedMember {
            name: "张三".into(),
            role: MemberRole::Planner,
            background: "资深架构师，负责整体方案拆解".into(),
            agent_type: None,
        },
        GeneratedMember {
            name: "李四".into(),
            role: MemberRole::Participant,
            background: "产品经理".into(),
            agent_type: None,
        },
    ];
    let prompt = build_prompt("重构登录模块", TeamMode::Collaboration, 1, &existing);
    assert!(prompt.contains("【已生成成员】"), "续批应携带已生成成员节");
    assert!(prompt.contains("张三（planner）"));
    assert!(prompt.contains("李四（participant）"));
    assert!(prompt.contains("生成 1 个"), "续批只要求补齐剩余数量");
}

#[test]
fn first_batch_prompt_has_no_existing_section() {
    let prompt = build_prompt("主题", TeamMode::Collaboration, 4, &[]);
    assert!(
        !prompt.contains("【已生成成员】"),
        "首批不应出现已生成成员节"
    );
}
