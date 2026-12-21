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
                Ok(response("慢响应"))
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
fn parse_decision_accepts_four_legal_shapes() {
    // 封闭协议（ADR-020 D3）：仅 4 种合法形状；allow 无 reason。
    assert_eq!(
        LlmAutoReviewer::parse_decision(r#"{"risk":"low","decision":"allow"}"#),
        Ok(ReviewDecision::Allow {
            risk: ReviewRisk::Low
        })
    );
    assert_eq!(
        LlmAutoReviewer::parse_decision(r#"{"risk":"medium","decision":"allow"}"#),
        Ok(ReviewDecision::Allow {
            risk: ReviewRisk::Medium
        })
    );
    assert_eq!(
        LlmAutoReviewer::parse_decision(r#"{"risk":"medium","decision":"deny","reason":"需授权"}"#),
        Ok(ReviewDecision::Deny {
            risk: ReviewRisk::Medium,
            reason: "需授权".into()
        })
    );
    assert_eq!(
        LlmAutoReviewer::parse_decision(r#"{"risk":"high","decision":"deny","reason":"外发凭据"}"#),
        Ok(ReviewDecision::Deny {
            risk: ReviewRisk::High,
            reason: "外发凭据".into()
        })
    );
}

#[test]
#[serial]
fn parse_decision_tolerates_fenced_json() {
    // 模型常把 JSON 包在解释文字 / 代码块里：提取首个对象即可。
    let text = "判定如下：\n```json\n{\"risk\":\"low\",\"decision\":\"allow\"}\n```";
    assert_eq!(
        LlmAutoReviewer::parse_decision(text),
        Ok(ReviewDecision::Allow {
            risk: ReviewRisk::Low
        })
    );
}

#[test]
#[serial]
fn parse_decision_rejects_forbidden_combinations() {
    // low+deny / high+allow 为协议硬禁止（ADR-020 D3）。
    assert!(LlmAutoReviewer::parse_decision(r#"{"risk":"low","decision":"deny","reason":"x"}"#)
        .unwrap_err()
        .contains("low 不得 deny"));
    assert!(LlmAutoReviewer::parse_decision(r#"{"risk":"high","decision":"allow"}"#)
        .unwrap_err()
        .contains("high 不得 allow"));
}

#[test]
#[serial]
fn parse_decision_rejects_protocol_violations() {
    // allow 必须恰好两成员（不允许偷塞 reason）。
    assert!(LlmAutoReviewer::parse_decision(
        r#"{"risk":"low","decision":"allow","reason":"偷偷带理由"}"#
    )
    .is_err());
    // 缺字段 / 未知值 / 非 JSON / 空文本一律 Err（fail-safe → 弹卡）。
    assert!(LlmAutoReviewer::parse_decision(r#"{"decision":"allow"}"#).is_err());
    assert!(LlmAutoReviewer::parse_decision(r#"{"risk":"critical","decision":"allow"}"#).is_err());
    assert!(LlmAutoReviewer::parse_decision("allow 该命令只读").is_err());
    assert!(LlmAutoReviewer::parse_decision("嗯嗯").is_err());
    assert!(LlmAutoReviewer::parse_decision("").is_err());
}

#[test]
#[serial]
fn parse_decision_fills_empty_deny_reason() {
    // deny 缺 reason 字段（两成员）或空理由 → 默认文案。
    assert_eq!(
        LlmAutoReviewer::parse_decision(r#"{"risk":"medium","decision":"deny"}"#),
        Ok(ReviewDecision::Deny {
            risk: ReviewRisk::Medium,
            reason: "AI 建议拒绝".into()
        })
    );
    assert_eq!(
        LlmAutoReviewer::parse_decision(r#"{"risk":"high","decision":"deny","reason":"  "}"#),
        Ok(ReviewDecision::Deny {
            risk: ReviewRisk::High,
            reason: "AI 建议拒绝".into()
        })
    );
}

#[tokio::test]
#[serial]
async fn provider_reply_maps_to_decision() {
    let decision = reviewer(StubBehavior::Reply(
        r#"{"risk":"medium","decision":"deny","reason":"与用户意图无关"}"#.into(),
    ))
    .review(input())
    .await;
    assert_eq!(
        decision,
        Ok(ReviewDecision::Deny {
            risk: ReviewRisk::Medium,
            reason: "与用户意图无关".into()
        })
    );
}

#[tokio::test]
#[serial]
async fn provider_error_fails_without_prefix() {
    // 失败返回 Err（不带「AI 审核未完成」前缀——前缀由 approval.rs 统一拼接）。
    let err = reviewer(StubBehavior::Fail).review(input()).await.unwrap_err();
    assert!(err.contains("调用失败"), "err={err}");
}

#[tokio::test]
#[serial]
async fn timeout_fails_with_timeout_reason() {
    let err = reviewer(StubBehavior::Slow(Duration::from_millis(200)))
        .with_timeout(Duration::from_millis(10))
        .review(input())
        .await
        .unwrap_err();
    assert!(err.contains("审核超时"), "err={err}");
}

#[test]
#[serial]
fn review_record_labels_match_decisions() {
    let allow = ReviewRecord::allowed("c1".into(), "PowerShell".into(), ReviewRisk::Low, 12);
    assert_eq!(allow.decision, "allow");
    assert_eq!(allow.risk.as_deref(), Some("low"));
    assert_eq!(allow.reason, "");
    let deny = ReviewRecord::denied(
        "c2".into(),
        "PowerShell".into(),
        ReviewRisk::High,
        "外发凭据",
        34,
    );
    assert_eq!(deny.decision, "deny");
    assert_eq!(deny.risk.as_deref(), Some("high"));
    assert_eq!(deny.reason, "外发凭据");
    let failed = ReviewRecord::failed("c3".into(), "PowerShell".into(), "审核超时（5000ms）", 56);
    assert_eq!(failed.decision, "failed");
    assert_eq!(failed.risk, None);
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
    // ADR-020 D6：闸门挡在调用前，默认 10s 硬超时（超时即「弹卡 + 未完成」）。
    assert_eq!(config.timeout_ms, 10_000);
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
