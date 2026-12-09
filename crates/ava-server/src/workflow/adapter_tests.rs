//! `adapter` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use std::future::Future;

use ava_harness::agents::SubAgentResult;
use ava_workflow::AgentProgress as WorkflowProgress;

/// 脚本化假宿主：返回预置结果（或错误）。
struct FakeHost {
    result: Result<SubAgentResult, String>,
}

/// 记录收到的 prompt 与 SubAgentOptions 的宿主（校验契约注入与字段映射）。
struct RecordingHost {
    prompt: std::sync::Mutex<Option<String>>,
    opts: std::sync::Mutex<Option<SubAgentOptions>>,
}

impl RecordingHost {
    fn new() -> Self {
        Self {
            prompt: std::sync::Mutex::new(None),
            opts: std::sync::Mutex::new(None),
        }
    }

    fn taken(&self) -> (String, SubAgentOptions) {
        (
            self.prompt
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
                .expect("host not called"),
            self.opts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
                .expect("host not called"),
        )
    }
}

impl SubAgentHost for RecordingHost {
    fn run<'a>(
        &'a self,
        prompt: &'a str,
        opts: SubAgentOptions,
        _on_progress: Option<SubAgentProgressFn>,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<SubAgentResult, String>> + Send + 'a>> {
        *self
            .prompt
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(prompt.to_string());
        *self
            .opts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(opts);
        Box::pin(std::future::ready(ok_result(None)))
    }
}

#[tokio::test]
async fn unspecified_agent_type_defaults_to_worker() {
    let host = Arc::new(RecordingHost::new());
    let runner = HostAgentRunner::new(Arc::clone(&host) as Arc<dyn SubAgentHost>);
    let _ = runner.run_agent(&params(false), ctx()).await;
    let (_, opts) = host.taken();
    assert_eq!(opts.agent_type.as_deref(), Some("worker"));
    assert!(matches!(opts.permission, SubAgentPermission::Trusted));
}

#[tokio::test]
async fn explicit_agent_type_passes_through() {
    let host = Arc::new(RecordingHost::new());
    let runner = HostAgentRunner::new(Arc::clone(&host) as Arc<dyn SubAgentHost>);
    let mut p = params(false);
    p.agent_type = Some("explore".to_string());
    let _ = runner.run_agent(&p, ctx()).await;
    let (_, opts) = host.taken();
    assert_eq!(opts.agent_type.as_deref(), Some("explore"));
}

#[tokio::test]
async fn structured_output_contract_is_injected_into_prompt() {
    // 契约注入（P1-1）：prompt 含字段清单与 fenced-JSON 要求，原文前缀保留。
    let host = Arc::new(RecordingHost::new());
    let runner = HostAgentRunner::new(Arc::clone(&host) as Arc<dyn SubAgentHost>);
    let mut p = params(true);
    p.structured_output = Some(serde_json::json!({
        "type": "object",
        "properties": {
            "score": {"type": "integer"},
            "summary": {"type": "string"}
        },
        "required": ["score"]
    }));
    let _ = runner.run_agent(&p, ctx()).await;
    let (prompt, _) = host.taken();
    assert!(
        prompt.starts_with("p\n\n"),
        "original prompt must be preserved: {prompt}"
    );
    assert!(
        prompt.contains("```json"),
        "contract must require fenced json: {prompt}"
    );
    assert!(
        prompt.contains("score"),
        "field list must be present: {prompt}"
    );
    assert!(
        prompt.contains("summary"),
        "field list must be present: {prompt}"
    );
    assert!(
        prompt.contains("必填"),
        "required marker must be present: {prompt}"
    );
}

#[tokio::test]
async fn generic_contract_injected_when_schema_has_no_properties() {
    let host = Arc::new(RecordingHost::new());
    let runner = HostAgentRunner::new(Arc::clone(&host) as Arc<dyn SubAgentHost>);
    let _ = runner.run_agent(&params(true), ctx()).await;
    let (prompt, _) = host.taken();
    assert!(prompt.contains("```json"));
}

impl SubAgentHost for FakeHost {
    fn run<'a>(
        &'a self,
        _prompt: &'a str,
        _opts: SubAgentOptions,
        _on_progress: Option<SubAgentProgressFn>,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<SubAgentResult, String>> + Send + 'a>> {
        Box::pin(std::future::ready(self.result.clone()))
    }
}

fn params(structured: bool) -> AgentRunParams {
    AgentRunParams {
        prompt: "p".to_string(),
        agent_type: None,
        model: None,
        max_tokens: None,
        max_turns: None,
        structured_output: structured.then_some(serde_json::json!({"type": "object"})),
        label: None,
        phase: None,
        isolation: None,
    }
}

fn ctx() -> AgentRunCtx {
    AgentRunCtx {
        run_id: "run".to_string(),
        seq: 0,
        token: tokio_util::sync::CancellationToken::new(),
        on_progress: None,
    }
}

fn ok_result(structured: Option<Value>) -> Result<SubAgentResult, String> {
    Ok(SubAgentResult {
        kind: "ok".to_string(),
        agent_id: None,
        output: "text".to_string(),
        structured,
        model: Some("m".to_string()),
        token_count: 11,
        tool_count: 2,
        input_tokens: 0,
        output_tokens: 7,
        cost_usd: 0.0,
        worktree_path: None,
    })
}

#[tokio::test]
async fn maps_ok_result_with_structured_precedence() {
    let runner = HostAgentRunner::new(Arc::new(FakeHost {
        result: ok_result(Some(serde_json::json!({"score": 3}))),
    }));
    let result = runner.run_agent(&params(false), ctx()).await;
    match result {
        AgentRunResult::Ok {
            output,
            output_tokens,
            token_count,
            tool_count,
            model,
        } => {
            assert_eq!(output, serde_json::json!({"score": 3}));
            assert_eq!(output_tokens, 7);
            assert_eq!(token_count, 11);
            assert_eq!(tool_count, 2);
            assert_eq!(model.as_deref(), Some("m"));
        }
        other => panic!("expected Ok, got {other:?}"),
    }
}

#[tokio::test]
async fn plain_output_wraps_as_string_when_unstructured() {
    let runner = HostAgentRunner::new(Arc::new(FakeHost {
        result: ok_result(None),
    }));
    let result = runner.run_agent(&params(false), ctx()).await;
    assert_eq!(
        result,
        AgentRunResult::Ok {
            output: Value::String("text".to_string()),
            output_tokens: 7,
            token_count: 11,
            tool_count: 2,
            model: Some("m".to_string()),
        }
    );
}

#[tokio::test]
async fn missing_structured_output_is_dead() {
    let runner = HostAgentRunner::new(Arc::new(FakeHost {
        result: ok_result(None),
    }));
    let result = runner.run_agent(&params(true), ctx()).await;
    assert_eq!(
        result,
        AgentRunResult::Dead {
            reason: DeadReason::NoStructuredOutput,
            detail: Some("text".to_string()),
        }
    );
}

#[tokio::test]
async fn missing_required_field_is_invalid_structured_output() {
    // 字段校验（P1-1）：required 字段缺失 → Dead(invalid-structured-output)。
    let runner = HostAgentRunner::new(Arc::new(FakeHost {
        result: ok_result(Some(serde_json::json!({}))),
    }));
    let mut p = params(true);
    p.structured_output = Some(serde_json::json!({
        "type": "object",
        "properties": {"score": {"type": "integer"}},
        "required": ["score"]
    }));
    assert_eq!(
        runner.run_agent(&p, ctx()).await,
        AgentRunResult::Dead {
            reason: DeadReason::InvalidStructuredOutput,
            detail: Some("structured output missing required field `score`".to_string()),
        }
    );
}

#[tokio::test]
async fn wrong_field_type_is_invalid_structured_output() {
    let runner = HostAgentRunner::new(Arc::new(FakeHost {
        result: ok_result(Some(serde_json::json!({"score": "high"}))),
    }));
    let mut p = params(true);
    p.structured_output = Some(serde_json::json!({
        "type": "object",
        "properties": {"score": {"type": "integer"}},
        "required": ["score"]
    }));
    assert_eq!(
        runner.run_agent(&p, ctx()).await,
        AgentRunResult::Dead {
            reason: DeadReason::InvalidStructuredOutput,
            detail: Some("field `score` expected type integer, got \"high\"".to_string()),
        }
    );
}

#[tokio::test]
async fn validated_structured_output_passes_through() {
    let runner = HostAgentRunner::new(Arc::new(FakeHost {
        result: ok_result(Some(serde_json::json!({"score": 3, "extra": true}))),
    }));
    let mut p = params(true);
    p.structured_output = Some(serde_json::json!({
        "type": "object",
        "properties": {"score": {"type": "integer"}},
        "required": ["score"]
    }));
    match runner.run_agent(&p, ctx()).await {
        AgentRunResult::Ok { output, .. } => {
            assert_eq!(output, serde_json::json!({"score": 3, "extra": true}));
        }
        other => panic!("expected Ok, got {other:?}"),
    }
}

#[tokio::test]
async fn optional_field_may_be_absent() {
    // required 未声明的字段缺失不校验；integer 宽容判定（3.0 视为整型）。
    let runner = HostAgentRunner::new(Arc::new(FakeHost {
        result: ok_result(Some(serde_json::json!({"score": 3.0}))),
    }));
    let mut p = params(true);
    p.structured_output = Some(serde_json::json!({
        "type": "object",
        "properties": {
            "score": {"type": "integer"},
            "summary": {"type": "string"}
        },
        "required": ["score"]
    }));
    match runner.run_agent(&p, ctx()).await {
        AgentRunResult::Ok { output, .. } => assert_eq!(output["score"], serde_json::json!(3.0)),
        other => panic!("expected Ok, got {other:?}"),
    }
}

#[tokio::test]
async fn runner_error_maps_to_dead_or_skipped_on_cancel() {
    let runner = HostAgentRunner::new(Arc::new(FakeHost {
        result: Err("boom".to_string()),
    }));
    assert_eq!(
        runner.run_agent(&params(false), ctx()).await,
        AgentRunResult::Dead {
            reason: DeadReason::RunnerThrew,
            detail: Some("boom".to_string())
        }
    );

    // 取消后的错误降级 Skipped。
    let token = tokio_util::sync::CancellationToken::new();
    token.cancel();
    let cancelled = AgentRunCtx {
        run_id: "run".to_string(),
        seq: 0,
        token,
        on_progress: None,
    };
    assert_eq!(
        runner.run_agent(&params(false), cancelled).await,
        AgentRunResult::Skipped
    );
}

#[tokio::test]
async fn progress_callback_is_bridged() {
    struct ProgressHost;
    impl SubAgentHost for ProgressHost {
        fn run<'a>(
            &'a self,
            _prompt: &'a str,
            _opts: SubAgentOptions,
            on_progress: Option<SubAgentProgressFn>,
        ) -> std::pin::Pin<Box<dyn Future<Output = Result<SubAgentResult, String>> + Send + 'a>>
        {
            Box::pin(async move {
                if let Some(on_progress) = on_progress {
                    on_progress(ava_harness::agents::SubAgentProgress {
                        agent_id: "a1".to_string(),
                        agent_type: "explore".to_string(),
                        thought: String::new(),
                        thought_thinking: None,
                        last_tool: Some("ReadFile".to_string()),
                        last_tool_args: None,
                        last_tool_status: None,
                        last_tool_result: None,
                        tool_count: 4,
                        tokens: 33,
                    });
                }
                Ok(SubAgentResult {
                    kind: "ok".to_string(),
                    agent_id: Some("a1".to_string()),
                    output: String::new(),
                    structured: None,
                    model: None,
                    token_count: 0,
                    tool_count: 0,
                    input_tokens: 0,
                    output_tokens: 0,
                    cost_usd: 0.0,
                    worktree_path: None,
                })
            })
        }
    }
    let received = Arc::new(std::sync::Mutex::new(None::<WorkflowProgress>));
    let sink = Arc::clone(&received);
    let ctx = AgentRunCtx {
        run_id: "run".to_string(),
        seq: 0,
        token: tokio_util::sync::CancellationToken::new(),
        on_progress: Some(Arc::new(move |p: WorkflowProgress| {
            *sink
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(p);
        })),
    };
    let runner = HostAgentRunner::new(Arc::new(ProgressHost));
    let _ = runner.run_agent(&params(false), ctx).await;
    let got = received
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
        .unwrap_or_else(|| panic!("progress not forwarded"));
    assert_eq!(got.token_count, 33);
    assert_eq!(got.tool_count, 4);
    assert_eq!(got.last_tool.as_deref(), Some("ReadFile"));
}
