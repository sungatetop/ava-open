//! `interactive` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use ava_harness::compaction::ContextUsage;
use ava_harness::tools::ports::PlanDecision;
use serial_test::serial;
use std::sync::Mutex as StdMutex;

// ---- fake 端口 ----

struct FakeAsker;

#[async_trait::async_trait]
impl QuestionAsker for FakeAsker {
    async fn ask(&self, _message: &str, _schema: &Value, _tool_call_id: &str) -> String {
        "选 A".to_string()
    }
}

struct FakeRequester(bool);

#[async_trait::async_trait]
impl DirectoryRequester for FakeRequester {
    async fn request(&self, _reason: &str, _path: &str, _writable: bool) -> bool {
        self.0
    }
}

struct FakeApprover(PlanDecision);

#[async_trait::async_trait]
impl PlanApprover for FakeApprover {
    async fn approve(&self, _plan: &str) -> PlanDecision {
        self.0.clone()
    }
}

struct FakeCtx {
    plan: bool,
    file: Option<String>,
    path: Option<String>,
}

impl SessionContext for FakeCtx {
    fn is_plan_mode(&self) -> bool {
        self.plan
    }
    fn plan_file_content(&self) -> Option<String> {
        self.file.clone()
    }
    fn plan_file_path(&self) -> Option<String> {
        self.path.clone()
    }
    fn enter_plan_mode(&self) {}
}

// ---- 脚手架 ----

fn deps(
    question_asker: Option<Arc<dyn QuestionAsker>>,
    plan_approver: Option<Arc<dyn PlanApprover>>,
    session_context: Option<Arc<dyn SessionContext>>,
    usage: Option<ContextUsage>,
) -> Arc<InteractiveDeps> {
    Arc::new(InteractiveDeps {
        question_asker,
        directory_requester: Some(Arc::new(FakeRequester(true))),
        plan_approver,
        session_context,
        measure: Arc::new(move || usage),
        context_window: 100_000,
        transcript: Arc::new(Mutex::new(test_session("interactive"))),
        mode_change_recorder: None,
        pending_handoff: Arc::new(Mutex::new(None)),
    })
}

fn test_session(tag: &str) -> Session {
    let dir = std::env::temp_dir().join(format!("ava_interactive_{tag}_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    Session::start(&dir, &dir).expect("session")
}

fn tool(
    kind_name: &str,
    tool_deps: Arc<InteractiveDeps>,
    notify: Option<InteractiveNotify>,
) -> (Arc<InteractiveTool>, CancellationToken) {
    (
        Arc::new(InteractiveTool {
            def: ToolDefinition {
                name: kind_name.into(),
                description: None,
                input_schema: serde_json::json!({"type": "object"}),
            },
            kind: InteractiveKind::from_name(kind_name).expect("kind"),
            deps: tool_deps,
            notify,
        }),
        CancellationToken::new(),
    )
}

fn call(name: &str, arguments: Value) -> ToolCall {
    ToolCall {
        id: "c1".into(),
        name: name.into(),
        arguments,
    }
}

async fn execute(
    t: &Arc<InteractiveTool>,
    c: &ToolCall,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    match AgentTool::execute(t.as_ref(), c, cancel, Arc::new(|_| {})).await {
        Ok(result) => Ok(result.details),
        Err(failure) => Err(failure.message),
    }
}

// ---- AskUserQuestion ----

/// 合法表单参数（对齐 `validate_ask_user_question_args` 期望结构）。
fn form_args(schema: Value) -> Value {
    serde_json::json!({ "message": "请选择", "schema": schema })
}

fn form_schema() -> Value {
    serde_json::json!({
        "type": "form",
        "title": "选择",
        "submit_label": "开始",
        "fields": [
            {"name": "choice", "label": "选项", "type": "select", "required": true,
             "options": [{"label": "A", "value": "a"}, {"label": "B", "value": "b"}]}
        ],
    })
}

#[tokio::test]
#[serial]
async fn ask_repairs_double_encoded_schema() {
    let (d, cancel) = tool(
        "AskUserQuestion",
        deps(Some(Arc::new(FakeAsker)), None, None, None),
        None,
    );
    // 双重编码 schema 修复后校验通过，答案经 question_result 包装。
    let c = call(
        "AskUserQuestion",
        form_args(serde_json::Value::String(
            serde_json::to_string(&form_schema()).unwrap(),
        )),
    );
    let v = execute(&d, &c, &cancel).await.expect("ok");
    assert_eq!(v["answer"], "选 A");
    assert_eq!(v["cancelled"], false);
    assert_eq!(v["question"], "请选择");
}

#[tokio::test]
#[serial]
async fn ask_invalid_args_is_error_result() {
    let (d, cancel) = tool("AskUserQuestion", deps(None, None, None, None), None);
    let c = call(
        "AskUserQuestion",
        serde_json::json!({"schema": {"type": "object"}}),
    );
    assert!(
        execute(&d, &c, &cancel).await.is_err(),
        "missing options should fail"
    );
}

#[tokio::test]
#[serial]
async fn ask_without_port_degrades() {
    let (d, cancel) = tool("AskUserQuestion", deps(None, None, None, None), None);
    let c = call("AskUserQuestion", form_args(form_schema()));
    let v = execute(&d, &c, &cancel).await.expect("ok");
    assert_eq!(v["error"], "asking isn't available in this surface");
}

#[tokio::test]
#[serial]
async fn ask_emits_question_requested() {
    let log: Arc<StdMutex<Vec<SessionEvent>>> = Arc::new(StdMutex::new(Vec::new()));
    let sink = Arc::clone(&log);
    let notify: InteractiveNotify = Arc::new(move |e: &SessionEvent| {
        sink.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(e.clone());
    });
    let (d, cancel) = tool(
        "AskUserQuestion",
        deps(Some(Arc::new(FakeAsker)), None, None, None),
        Some(notify),
    );
    let c = call("AskUserQuestion", form_args(form_schema()));
    let _ = execute(&d, &c, &cancel).await;
    let events = log.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(events.len(), 1);
    let v = serde_json::to_value(&events[0]).unwrap();
    assert_eq!(v["type"], "question_requested");
    assert_eq!(v["tool_call_id"], "c1");
}

// ---- RequestDirectory ----

#[tokio::test]
#[serial]
async fn request_directory_grants() {
    let (d, cancel) = tool("RequestDirectory", deps(None, None, None, None), None);
    let c = call(
        "RequestDirectory",
        serde_json::json!({"reason": "写文件", "path": "out/", "writable": true}),
    );
    let v = execute(&d, &c, &cancel).await.expect("ok");
    assert_eq!(v["granted"], true);
}

#[tokio::test]
#[serial]
async fn request_directory_without_port_degrades() {
    let base = deps(None, None, None, None);
    let tool_deps = Arc::new(InteractiveDeps {
        directory_requester: None,
        question_asker: base.question_asker.clone(),
        plan_approver: base.plan_approver.clone(),
        session_context: base.session_context.clone(),
        measure: Arc::clone(&base.measure),
        context_window: base.context_window,
        transcript: Arc::clone(&base.transcript),
        mode_change_recorder: None,
        pending_handoff: Arc::new(Mutex::new(None)),
    });
    let (d, cancel) = tool("RequestDirectory", tool_deps, None);
    let v = execute(
        &d,
        &call("RequestDirectory", serde_json::json!({})),
        &cancel,
    )
    .await
    .expect("ok");
    assert_eq!(v["granted"], false);
    assert_eq!(
        v["error"],
        "directory requests aren't available in this surface"
    );
}

// ---- ProposePlan ----

#[tokio::test]
#[serial]
async fn propose_plan_requires_plan_mode() {
    let (d, cancel) = tool(
        "ProposePlan",
        deps(
            None,
            None,
            Some(Arc::new(FakeCtx {
                plan: false,
                file: None,
                path: None,
            })),
            None,
        ),
        None,
    );
    let v = execute(
        &d,
        &call("ProposePlan", serde_json::json!({"plan": "p"})),
        &cancel,
    )
    .await
    .expect("ok");
    assert_eq!(v["error"], "ProposePlan is only available in plan mode");
}

#[tokio::test]
#[serial]
async fn propose_plan_empty_falls_back_to_plan_file() {
    let (d, cancel) = tool(
        "ProposePlan",
        deps(
            None,
            None,
            Some(Arc::new(FakeCtx {
                plan: true,
                file: None,
                path: None,
            })),
            None,
        ),
        None,
    );
    let v = execute(&d, &call("ProposePlan", serde_json::json!({})), &cancel)
        .await
        .expect("ok");
    assert_eq!(
        v["error"],
        "plan is empty — write the plan file first, or pass the plan argument"
    );
}

#[tokio::test]
#[serial]
async fn propose_plan_rejected_carries_feedback() {
    let (d, cancel) = tool(
        "ProposePlan",
        deps(
            None,
            Some(Arc::new(FakeApprover(PlanDecision::rejected(Some(
                "改".into(),
            ))))),
            Some(Arc::new(FakeCtx {
                plan: true,
                file: None,
                path: None,
            })),
            None,
        ),
        None,
    );
    let v = execute(
        &d,
        &call("ProposePlan", serde_json::json!({"plan": "p"})),
        &cancel,
    )
    .await;
    // KeepPlanning → 工具失败，错误文本携带用户意见（对齐 dsh throw Error 语义）。
    let err = v.expect_err("keep_planning maps to Err");
    assert_eq!(err, "plan not approved; keep planning — user feedback: 改");
}

#[tokio::test]
#[serial]
async fn propose_plan_dismissed_waits_for_user() {
    let (d, cancel) = tool(
        "ProposePlan",
        deps(
            None,
            Some(Arc::new(FakeApprover(PlanDecision::dismissed()))),
            Some(Arc::new(FakeCtx {
                plan: true,
                file: None,
                path: None,
            })),
            None,
        ),
        None,
    );
    let v = execute(
        &d,
        &call("ProposePlan", serde_json::json!({"plan": "p"})),
        &cancel,
    )
    .await;
    // Dismissed → 工具失败，模型保持 plan 模式等待用户下一条消息。
    let err = v.expect_err("dismissed maps to Err");
    assert_eq!(
        err,
        "plan review dismissed; stay in plan mode and wait for the user's next message"
    );
}

#[tokio::test]
#[serial]
async fn propose_plan_approved_persists_exit_meta_and_reports_mode() {
    let tool_deps = deps(
        None,
        Some(Arc::new(FakeApprover(PlanDecision::approved_with(
            PlanMode::Auto,
        )))),
        Some(Arc::new(FakeCtx {
            plan: true,
            file: Some("计划".into()),
            path: Some(".ava/plans/p.md".into()),
        })),
        None,
    );
    let (d, cancel) = tool("ProposePlan", tool_deps, None);
    let v = execute(&d, &call("ProposePlan", serde_json::json!({})), &cancel)
        .await
        .expect("ok");
    assert_eq!(v["approved"], true);
    assert_eq!(v["mode"], "auto");
    assert_eq!(v["plan_file"], ".ava/plans/p.md");
    // plan_exit 衔接 meta 已落盘（is_meta user item）：读会话 jsonl 验证。
    let dir = std::env::temp_dir().join(format!(
        "ava_interactive_interactive_{}",
        std::process::id()
    ));
    let jsonl = std::fs::read_dir(&dir)
        .expect("dir")
        .filter_map(std::result::Result::ok)
        .find(|e| e.path().extension().is_some_and(|ext| ext == "jsonl"))
        .expect("jsonl")
        .path();
    let content = std::fs::read_to_string(jsonl).expect("jsonl content");
    assert!(content.contains("plan mode exited"));
}

// ---- EnterPlanMode ----

#[test]
#[serial]
fn enter_plan_mode_gates_and_enters() {
    // 无 ctx 降级。
    let (d, _) = tool("EnterPlanMode", deps(None, None, None, None), None);
    assert_eq!(d.enter_plan_mode()["entered"], false);
    // 已在 plan 模式拒绝重复进入。
    let (d, _) = tool(
        "EnterPlanMode",
        deps(
            None,
            None,
            Some(Arc::new(FakeCtx {
                plan: true,
                file: None,
                path: None,
            })),
            None,
        ),
        None,
    );
    let v = d.enter_plan_mode();
    assert_eq!(v["entered"], false);
    assert!(v["error"]
        .as_str()
        .expect("err")
        .contains("already in plan mode"));
}

// ---- GetContextRemaining ----

#[test]
#[serial]
fn context_remaining_unknown_before_first_response() {
    let (d, _) = tool("GetContextRemaining", deps(None, None, None, None), None);
    let v = d.context_remaining();
    assert_eq!(v["tokens_used"], Value::Null);
    assert_eq!(v["context_window"], 100_000);
    assert!(v["detail"].as_str().expect("detail").contains("unknown"));
}

#[test]
#[serial]
fn context_remaining_reports_usage_and_threshold() {
    let (d, _) = tool(
        "GetContextRemaining",
        deps(
            None,
            None,
            None,
            Some(ContextUsage {
                used_tokens: 30_000,
                max_tokens: 100_000,
                used_percent: 30,
            }),
        ),
        None,
    );
    let v = d.context_remaining();
    assert_eq!(v["tokens_used"], 30_000);
    assert_eq!(v["tokens_left"], 70_000);
    // 预算不变量阈值：100_000 − max(13_000, 摘要 headroom 16_384)。
    assert_eq!(v["auto_compact_threshold"], 83_616);
    assert_eq!(v["used_percent"], 30);
}

#[test]
#[serial]
fn context_remaining_follows_realtime_denominator() {
    // 有占用基线时分母/百分比取 measure 实时值（模型切换 / 自愈覆盖后跟随，
    // 对齐 cc 每次渲染实时解析），不用装配期静态 context_window（100_000）。
    let (d, _) = tool(
        "GetContextRemaining",
        deps(
            None,
            None,
            None,
            Some(ContextUsage {
                used_tokens: 30_000,
                max_tokens: 50_000,
                used_percent: 60,
            }),
        ),
        None,
    );
    let v = d.context_remaining();
    assert_eq!(v["context_window"], 50_000);
    assert_eq!(v["tokens_left"], 20_000);
    // 阈值随实时分母派生：50_000 − max(13_000, 摘要 headroom 16_384)。
    assert_eq!(v["auto_compact_threshold"], 33_616);
    assert_eq!(v["used_percent"], 60);
}

// ---- NewContext ----

#[tokio::test]
#[serial]
async fn new_context_accepts_and_registers_pending_handoff() {
    let d = deps(None, None, None, None);
    let (t, cancel) = tool("NewContext", Arc::clone(&d), None);
    let result = AgentTool::execute(
        t.as_ref(),
        &call(
            "NewContext",
            serde_json::json!({
                "summary": "1) Intent: ship feature\n6) Next: run tests",
                "files": ["src/lib.rs", "src/lib.rs", " main.rs "],
            }),
        ),
        &cancel,
        Arc::new(|_| {}),
    )
    .await
    .expect("accepted");
    // 正常工具结果返回：run 不终止（批后钩子提交边界，同一 run 续跑）。
    assert!(!result.terminate);
    assert_eq!(result.details["switched"], true);
    assert_eq!(result.details["files"].as_array().map(Vec::len), Some(2));
    // pending 槽登记（去重保序 + trim）。
    let pending = d.pending_handoff.lock().unwrap().take().expect("pending");
    assert_eq!(pending.note, "1) Intent: ship feature\n6) Next: run tests");
    assert_eq!(
        pending.files,
        vec!["src/lib.rs".to_string(), "main.rs".to_string()]
    );
}

#[tokio::test]
#[serial]
async fn new_context_rejects_invalid_args_without_side_effects() {
    let d = deps(None, None, None, None);
    let (t, cancel) = tool("NewContext", Arc::clone(&d), None);
    let failure = AgentTool::execute(
        t.as_ref(),
        &call("NewContext", serde_json::json!({ "summary": "   " })),
        &cancel,
        Arc::new(|_| {}),
    )
    .await
    .expect_err("empty note rejected");
    assert!(failure.message.contains("summary is required"));
    // 校验失败零副作用：pending 未登记（模型可修正重试）。
    assert!(d.pending_handoff.lock().unwrap().is_none());
}

// ---- replace_in_context ----

#[test]
#[serial]
fn replace_in_context_swaps_tools_and_marks_metadata_approval_free() {
    let mut context = AgentContext::default();
    for name in INTERACTIVE_TOOL_NAMES {
        context.tools.push(Arc::new(PlaceholderTool(name.into())));
    }
    context
        .tools
        .push(Arc::new(PlaceholderTool("ReadFile".into())));
    let mut metadata = HashMap::new();
    metadata.insert(
        "ReadFile".to_string(),
        ToolMetadata {
            risk_level: "low".to_string(),
            requires_approval: true,
            category: "fs".to_string(),
        },
    );
    replace_in_context(
        &mut context,
        Some(&deps(None, None, None, None)),
        None,
        &mut metadata,
    );
    for name in INTERACTIVE_TOOL_NAMES {
        let t = context.find_tool(name).expect("replaced");
        assert_eq!(t.definition().name, name);
        let m = &metadata[name];
        assert!(!m.requires_approval);
        assert_eq!(m.risk_level, "low");
        assert_eq!(m.category, "interactive");
    }
    // 非交互工具不动。
    assert!(metadata["ReadFile"].requires_approval);
}

#[test]
#[serial]
fn replace_in_context_noop_without_deps() {
    let mut context = AgentContext::default();
    context
        .tools
        .push(Arc::new(PlaceholderTool("AskUserQuestion".into())));
    let mut metadata = HashMap::new();
    replace_in_context(&mut context, None, None, &mut metadata);
    assert!(metadata.is_empty());
}

/// builtin 占位载体桩（验证 definition 复用）。
struct PlaceholderTool(String);

impl AgentTool for PlaceholderTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.0.clone(),
            description: Some("builtin placeholder".into()),
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    fn execute(
        &self,
        _call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        Box::pin(async { Ok(AgentToolResult::text("")) })
    }
}
