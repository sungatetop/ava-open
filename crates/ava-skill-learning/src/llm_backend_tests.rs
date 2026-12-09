//! `llm_backend` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::backend::ObserverBackendContext;

fn obs(id: &str, text: &str) -> SkillObservation {
    SkillObservation {
        id: id.into(),
        timestamp: "t".into(),
        event: ObservationEvent::UserMessage,
        session_id: "s".into(),
        project_id: "p".into(),
        project_name: "P".into(),
        cwd: "/tmp".into(),
        tool_name: None,
        tool_input: None,
        tool_output: None,
        message_text: Some(text.into()),
        outcome: None,
        source: None,
        turn: None,
        content_hash: None,
    }
}

#[test]
fn parse_response_extracts() {
    let json = r#"[{"trigger":"When X","action":"Do Y","confidence":0.8,"domain":"workflow","evidence":["did Y and it worked"]}]"#;
    let out = LlmObserverBackend::parse_response(json, &ObserverBackendContext::default(), &[]);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].trigger, "When X");
    assert_eq!(out[0].domain, InstinctDomain::Workflow);
    assert_eq!(out[0].evidence, vec!["did Y and it worked".to_string()]);
    // 未传观察 id 时候选不挂 observation_ids
    assert_eq!(out[0].observation_ids, None);
}

#[test]
fn parse_response_truncates_fields() {
    let json = format!(
        r#"[{{"trigger":"{}","action":"{}","confidence":0.8,"evidence":["{}"]}}]"#,
        "t".repeat(100),
        "a".repeat(150),
        "e".repeat(300)
    );
    let out =
        LlmObserverBackend::parse_response(&json, &ObserverBackendContext::default(), &[]);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].trigger.chars().count(), 80);
    assert_eq!(out[0].action.chars().count(), 120);
    // evidence 单条截断到 200 字符 + 省略号
    assert_eq!(out[0].evidence[0].chars().count(), MAX_EVIDENCE_CHARS + 1);
    assert!(out[0].evidence[0].ends_with('…'));
}

#[test]
fn parse_response_drops_missing_evidence() {
    let json = r#"[{"trigger":"T","action":"A","confidence":0.9},{"trigger":"T2","action":"A2","confidence":0.8,"evidence":["e"]}]"#;
    let out = LlmObserverBackend::parse_response(json, &ObserverBackendContext::default(), &[]);
    // evidence 缺失的候选整体丢弃（视为模型输出不合格）
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].trigger, "T2");
}

#[test]
fn parse_response_scope_defaults_to_project() {
    let json = r#"[{"trigger":"T","action":"A","confidence":0.5,"scope":"global","evidence":["e"]},{"trigger":"T2","action":"A2","confidence":0.5,"evidence":["e"]}]"#;
    let out = LlmObserverBackend::parse_response(json, &ObserverBackendContext::default(), &[]);
    assert_eq!(out[0].scope, SkillLearningScope::Global);
    // scope 缺失兜底 project（global 仅显式）
    assert_eq!(out[1].scope, SkillLearningScope::Project);
}

#[test]
fn parse_response_clamps_confidence() {
    let json = r#"[{"trigger":"T","action":"A","confidence":"high","evidence":["e"]}]"#;
    let out = LlmObserverBackend::parse_response(json, &ObserverBackendContext::default(), &[]);
    // confidence 非数值兜底 0.5
    assert_eq!(out[0].confidence, 0.5);
}

#[test]
fn parse_response_attaches_observation_ids() {
    let json = r#"[{"trigger":"T","action":"A","confidence":0.5,"evidence":["e"]}]"#;
    let ids = vec!["a".to_string(), "b".to_string()];
    let out =
        LlmObserverBackend::parse_response(json, &ObserverBackendContext::default(), &ids);
    assert_eq!(out[0].observation_ids, Some(vec!["a".to_string(), "b".to_string()]));
}

#[test]
fn parse_response_handles_noise() {
    let json = "here is my answer\n[{\"trigger\":\"T\",\"action\":\"A\",\"confidence\":0.5,\"evidence\":[\"e\"]}]\nthanks";
    let out = LlmObserverBackend::parse_response(json, &ObserverBackendContext::default(), &[]);
    assert_eq!(out.len(), 1);
}

#[test]
fn parse_response_empty_on_bad() {
    assert!(LlmObserverBackend::parse_response(
        "no array",
        &ObserverBackendContext::default(),
        &[]
    )
    .is_empty());
}

#[test]
fn render_user_prompt_builds() {
    let prompt = LlmObserverBackend::render_user_prompt(&[obs("1", "hello")]);
    assert!(prompt.contains("#1 | event=user_message | text=\"hello\""));
    assert!(prompt.contains("JSON array"));
}

#[test]
fn render_user_prompt_caps_to_tail_30() {
    let observations: Vec<SkillObservation> =
        (0..35).map(|i| obs(&format!("id-{i}"), &format!("msg-{i}"))).collect();
    let prompt = LlmObserverBackend::render_user_prompt(&observations);
    // 仅渲染尾部 30 条：#1 对应第 35-30=5 条（msg-5），#30 对应 msg-34
    assert!(prompt.contains("#1 | event=user_message | text=\"msg-5\""));
    assert!(prompt.contains("#30 | event=user_message | text=\"msg-34\""));
    assert!(prompt.contains("msg-34"));
    assert!(!prompt.contains("msg-4"));
}

// 验证 analyze 在降级时返回启发式结果（不 panic）
#[test]
fn analyze_degrades_gracefully() {
    // 构造一个 force_degrade 后端
    let backend = LlmObserverBackend {
        provider: Arc::new(NoopProvider),
        model: "m".into(),
        circuit: CircuitState::default(),
        calls: AtomicU32::new(0),
        force_degrade: Mutex::new(true),
    };
    let observations = vec![SkillObservation {
        id: "1".into(),
        timestamp: "t".into(),
        event: ObservationEvent::UserMessage,
        session_id: "s".into(),
        project_id: "p".into(),
        project_name: "P".into(),
        cwd: "/tmp".into(),
        tool_name: None,
        tool_input: None,
        tool_output: None,
        message_text: Some("不要用 A，应该用 B".into()),
        outcome: None,
        source: None,
        turn: None,
        content_hash: None,
    }];
    let out = backend.analyze(&observations, &ObserverBackendContext::default());
    // 降级到启发式，应提取到用户纠正
    assert!(!out.is_empty());
}

struct NoopProvider;
#[async_trait]
impl ava_providers::Provider for NoopProvider {
    async fn send_message(
        &self,
        _request: &ava_providers::types::MessageRequest,
        _on_retry: Option<ava_providers::RetryListener<'_>>,
    ) -> ava_providers::Result<ava_providers::types::MessageResponse> {
        Err(ava_providers::error::ApiError::Provider {
            status: 500,
            message: "noop".into(),
            body: String::new(),
        })
    }
    async fn stream_message(
        &self,
        _request: &ava_providers::types::MessageRequest,
        _on_retry: Option<ava_providers::RetryListener<'_>>,
    ) -> ava_providers::Result<ava_providers::provider::EventStream> {
        Err(ava_providers::error::ApiError::Provider {
            status: 500,
            message: "noop".into(),
            body: String::new(),
        })
    }
    fn kind(&self) -> ava_providers::ProviderKind {
        ava_providers::ProviderKind::OpenAiCompatible
    }
}
