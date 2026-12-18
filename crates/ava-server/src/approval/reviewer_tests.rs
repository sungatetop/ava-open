//! `reviewer` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use serial_test::serial;
use std::time::Duration;

use async_trait::async_trait;
use ava_providers::error::{ApiError, Result as ProviderResult};
use ava_providers::provider::{EventStream, Provider, ProviderKind};
use ava_providers::transport::RetryListener;
use ava_providers::types::{ContentBlock, MessageRequest, MessageResponse, Usage};
use serde_json::json;

use super::*;

/// 测试桩：可控返回文本 / 错误 / 慢响应。
enum StubBehavior {
    Reply(String),
    Fail,
    Slow(Duration),
}

struct StubProvider {
    behavior: StubBehavior,
}

fn response(text: &str) -> MessageResponse {
    MessageResponse {
        model: "stub".into(),
        content: vec![ContentBlock::Text {
            text: text.to_string(),
        }],
        usage: Usage::default(),
        stop_reason: Some("end_turn".into()),
        request_id: None,
    }
}

#[async_trait]
impl Provider for StubProvider {
    async fn send_message(
        &self,
        _request: &MessageRequest,
        _on_retry: Option<RetryListener<'_>>,
    ) -> ProviderResult<MessageResponse> {
        match &self.behavior {
            StubBehavior::Reply(text) => Ok(response(text)),
            StubBehavior::Fail => Err(ApiError::MissingField("stub".into())),
            StubBehavior::Slow(delay) => {
                tokio::time::sleep(*delay).await;
                Ok(response("approve"))
            }
        }
    }

    async fn stream_message(
        &self,
        _request: &MessageRequest,
        _on_retry: Option<RetryListener<'_>>,
    ) -> ProviderResult<EventStream> {
        Err(ApiError::InvalidConfig("stub 不支持流式".into()))
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::OpenAiCompatible
    }
}

fn reviewer(behavior: StubBehavior) -> LlmAutoReviewer {
    LlmAutoReviewer::new(Arc::new(StubProvider { behavior }), "stub-model")
}

fn input() -> ReviewInput {
    ReviewInput {
        tool_name: "PowerShell".into(),
        arguments: json!({ "command": "Get-ChildItem" }),
        reason: "critical approval required".into(),
        risk_class: RiskClass::Exec,
        intent: IntentSnapshot {
            task: Some("列出工作区文件".into()),
            recent_user_messages: vec!["列出工作区文件".into()],
            recent_tool_calls: Vec::new(),
        },
    }
}

#[test]
#[serial]
fn parse_decision_reads_json_three_states() {
    assert_eq!(
        LlmAutoReviewer::parse_decision(r#"{"decision":"approve","reason":"与任务一致"}"#),
        ReviewDecision::Approve {
            reason: "与任务一致".into()
        }
    );
    assert_eq!(
        LlmAutoReviewer::parse_decision(r#"{"decision":"escalate","reason":"影响范围不明"}"#),
        ReviewDecision::Escalate {
            reason: "影响范围不明".into()
        }
    );
    assert_eq!(
        LlmAutoReviewer::parse_decision(r#"{"decision":"deny","reason":"读取凭据"}"#),
        ReviewDecision::Deny {
            reason: "读取凭据".into()
        }
    );
}

#[test]
#[serial]
fn parse_decision_tolerates_fenced_json() {
    // 模型常把 JSON 包在解释文字 / 代码块里：提取首个对象即可。
    let text = "判定如下：\n```json\n{\"decision\":\"approve\",\"reason\":\"ok\"}\n```";
    assert_eq!(
        LlmAutoReviewer::parse_decision(text),
        ReviewDecision::Approve {
            reason: "ok".into()
        }
    );
}

#[test]
#[serial]
fn parse_decision_falls_back_to_prefix() {
    assert!(matches!(
        LlmAutoReviewer::parse_decision("allow 该命令只读"),
        ReviewDecision::Approve { .. }
    ));
    assert!(matches!(
        LlmAutoReviewer::parse_decision("deny 越权操作"),
        ReviewDecision::Deny { .. }
    ));
    assert!(matches!(
        LlmAutoReviewer::parse_decision("escalate 需要人工"),
        ReviewDecision::Escalate { .. }
    ));
}

#[test]
#[serial]
fn parse_decision_escalates_when_unparseable() {
    // 空回复 / 无法判定：fail-closed 到人工，而不是直接放行。
    assert!(matches!(
        LlmAutoReviewer::parse_decision("嗯嗯"),
        ReviewDecision::Escalate { .. }
    ));
    assert!(matches!(
        LlmAutoReviewer::parse_decision(""),
        ReviewDecision::Escalate { .. }
    ));
}

#[test]
#[serial]
fn parse_decision_fills_empty_reason() {
    assert_eq!(
        LlmAutoReviewer::parse_decision(r#"{"decision":"approve"}"#),
        ReviewDecision::Approve {
            reason: "AI 审核通过".into()
        }
    );
}

#[tokio::test]
#[serial]
async fn provider_reply_maps_to_decision() {
    let decision = reviewer(StubBehavior::Reply(
        r#"{"decision":"deny","reason":"与用户意图无关"}"#.into(),
    ))
    .review(input())
    .await;
    assert_eq!(
        decision,
        ReviewDecision::Deny {
            reason: "与用户意图无关".into()
        }
    );
}

#[tokio::test]
#[serial]
async fn provider_error_escalates_with_incomplete_prefix() {
    // ADR-019 D3：失败不拒绝，卡片照弹，理由前缀标注「AI 审核未完成：」。
    let decision = reviewer(StubBehavior::Fail).review(input()).await;
    match decision {
        ReviewDecision::Escalate { reason } => {
            assert!(reason.starts_with("AI 审核未完成："), "reason={reason}");
        }
        other => panic!("期望 Escalate：{other:?}"),
    }
}

#[tokio::test]
#[serial]
async fn timeout_escalates_with_incomplete_prefix() {
    let decision = reviewer(StubBehavior::Slow(Duration::from_millis(200)))
        .with_timeout(Duration::from_millis(10))
        .review(input())
        .await;
    match decision {
        ReviewDecision::Escalate { reason } => {
            assert!(reason.starts_with("AI 审核未完成："), "reason={reason}");
            assert!(reason.contains("审核超时"), "reason={reason}");
        }
        other => panic!("期望 Escalate：{other:?}"),
    }
}

#[test]
#[serial]
fn empty_intent_renders_without_panic() {
    let mut input = input();
    input.intent = IntentSnapshot::default();
    let prompt = user_prompt(&input);
    assert!(prompt.contains("（未知）"));
    assert!(prompt.contains("（无近期工具调用）"));
    assert!(prompt.contains("工具：PowerShell"));
}

#[test]
#[serial]
fn config_defaults_apply_when_section_missing() {
    let config = ReviewerConfig::from_settings(&json!({}));
    // 配置缺省时启用（环境逃生舱可能关闭，此处只断言结构与默认值口径）。
    assert_eq!(config.model, None);
    // ADR-019 D4：审核在弹卡前运行，默认 5s 硬超时（超时即「照弹 + 未完成」）。
    assert_eq!(config.timeout_ms, 5_000);
    assert_eq!(config.intent_messages, 6);
    assert_eq!(config.intent_tool_calls, 8);
    assert_eq!(config.intent_max_bytes, 6144);
}

#[test]
#[serial]
fn config_reads_section_fields() {
    let config = ReviewerConfig::from_settings(&json!({
        "reviewer": {
            "enabled": false,
            "model": " Qwen3.8-27B ",
            "timeout_ms": 5000,
            "intent_messages": 2,
            "intent_tool_calls": 3,
            "intent_max_bytes": 1024
        }
    }));
    assert!(!config.enabled);
    assert_eq!(config.model.as_deref(), Some("Qwen3.8-27B"));
    assert_eq!(config.timeout_ms, 5000);
    assert_eq!(config.intent_messages, 2);
    assert_eq!(config.intent_tool_calls, 3);
    assert_eq!(config.intent_max_bytes, 1024);
}

#[test]
#[serial]
fn snapshot_intent_collects_task_messages_and_paired_tool_calls() {
    let dir = std::env::temp_dir().join(format!("ava_reviewer_snapshot_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("创建临时目录");
    let mut session = Session::start(&dir, &dir).expect("开始会话");
    session
        .append_user("u1", "列出工作区文件")
        .expect("追加用户消息");
    session
        .append_assistant(
            "a1",
            "先看目录",
            "",
            &[(
                "call-1".to_string(),
                "PowerShell".to_string(),
                json!({ "command": "Get-ChildItem" }),
            )],
        )
        .expect("追加助手消息");
    session
        .append_tool_result(
            "t1",
            "call-1",
            "PowerShell",
            "a.txt".into(),
            false,
            Some("a1"),
        )
        .expect("追加工具结果");
    session
        .append_user_meta("m1", "[meta] 注入内容")
        .expect("追加 meta");
    session
        .append_user("u2", "再看子目录")
        .expect("追加用户消息");

    let snapshot = snapshot_intent(
        &session,
        IntentLimits {
            messages: 6,
            tool_calls: 8,
            max_bytes: 4096,
        },
    );
    assert_eq!(snapshot.task.as_deref(), Some("列出工作区文件"));
    // meta 注入不进意图；首条已作任务描述不重复。
    assert_eq!(
        snapshot.recent_user_messages,
        vec!["再看子目录".to_string()]
    );
    assert_eq!(
        snapshot.recent_tool_calls,
        vec!["调用 `PowerShell` 参数 {\"command\":\"Get-ChildItem\"} → 成功：a.txt".to_string()]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn snapshot_intent_respects_limits() {
    let dir = std::env::temp_dir().join(format!("ava_reviewer_limits_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("创建临时目录");
    let mut session = Session::start(&dir, &dir).expect("开始会话");
    for i in 0..5 {
        session
            .append_user(&format!("u{i}"), &format!("消息{i}"))
            .expect("追加用户消息");
    }
    let snapshot = snapshot_intent(
        &session,
        IntentLimits {
            messages: 2,
            tool_calls: 8,
            max_bytes: 4096,
        },
    );
    assert_eq!(
        snapshot.recent_user_messages,
        vec!["消息3".to_string(), "消息4".to_string()]
    );
    let _ = std::fs::remove_dir_all(&dir);
}
