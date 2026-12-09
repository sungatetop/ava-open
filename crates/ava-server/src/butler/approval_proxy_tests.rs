//! `approval_proxy` 模块单元测试（信件组装与文案契约；门禁链路属集成面）。

use super::{build_letter, ApprovalRequest};
use crate::butler::roster::ApprovalPolicy;

fn letter(policy: ApprovalPolicy, command: Option<&str>, reason: &str) -> String {
    build_letter(&ApprovalRequest {
        session_id: "w-1".to_string(),
        worker_title: "修复登录页".to_string(),
        tool_name: "shell".to_string(),
        command: command.map(str::to_string),
        arguments: r#"{"file":"a.txt"}"#.to_string(),
        reason: reason.to_string(),
        policy,
        tool_call_id: "call-9".to_string(),
    })
}

#[test]
fn letter_contains_ids_tool_command_and_policy() {
    let text = letter(ApprovalPolicy::Auto, Some("cargo build"), "构建产物");
    assert!(text.contains("w-1"), "信件须携带 worker 会话 id");
    assert!(text.contains("call-9"), "信件须携带审批 id（代批回填键）");
    assert!(text.contains("cargo build"));
    assert!(text.contains("构建产物"));
    assert!(text.contains("auto"));
    assert!(text.contains("resolve_approval"), "信件指路代批工具");
    assert!(text.contains("send_message_to_user"), "信件指路升级工具");
}

#[test]
fn letter_escalate_policy_forbids_proxy() {
    let text = letter(ApprovalPolicy::Escalate, None, "");
    assert!(text.contains("escalate"));
    assert!(text.contains("不要代批"), "escalate 策略信件须禁止代批");
}

#[test]
fn letter_prefers_command_over_raw_arguments() {
    let text = letter(ApprovalPolicy::Auto, Some("npm test"), "跑测试");
    assert!(text.contains("npm test"));
    assert!(!text.contains("a.txt"), "有 command 时不得回退原始参数串");
}

#[test]
fn letter_falls_back_to_arguments_without_command() {
    let text = letter(ApprovalPolicy::Auto, None, "");
    assert!(text.contains("a.txt"));
}

#[test]
fn letter_truncates_long_command() {
    let long = "x".repeat(500);
    let text = letter(ApprovalPolicy::Auto, Some(&long), "");
    let line = text
        .lines()
        .find(|l| l.contains("命令/参数"))
        .expect("应含命令行");
    assert!(
        line.chars().count() < 240,
        "命令摘要须截断（≤200 字符量级）"
    );
}

#[test]
fn letter_empty_reason_placeholder() {
    let text = letter(ApprovalPolicy::Auto, None, "  ");
    assert!(text.contains("（未说明）"), "空理由以占位标注");
}
