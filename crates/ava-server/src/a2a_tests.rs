//! a2a 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use serial_test::serial;
use std::time::{Duration, Instant};

use ava_a2a::{AgentCapabilities, AsyncStreamingHandler, Message, Part, Role};

use super::{
    a2a_reply_from_metadata, approval_prompt_text, broadcast_artifacts, build_agent_card,
    build_artifacts, dispatch_backfill, input_required_metadata, plan_resume, sender_from_metadata,
    sender_tag, skill_from_metadata, skill_route_prefix, A2aDecisionSink, AgentCardParams,
    ContextSessionMap, InputKind, ResumePlan, SuspendedInput, SuspendedInputs,
    INPUT_REQUIRED_TIMEOUT,
};

fn card_params(auth_required: bool) -> AgentCardParams {
    AgentCardParams {
        name: "inst".to_string(),
        description: "desc".to_string(),
        endpoint: "http://127.0.0.1:8765/a2a".to_string(),
        capabilities: Default::default(),
        skills: Vec::new(),
        auth_required,
    }
}

#[test]
#[serial]
fn card_declares_bearer_security_when_auth_required() {
    let card = build_agent_card(&card_params(true));

    // 官方 AgentCard 规范：securitySchemes 声明 bearer，securityRequirements 要求它。
    assert!(
        card.security_schemes.contains_key("bearer"),
        "securitySchemes should declare bearer scheme"
    );
    assert_eq!(
        card.security_requirements.len(),
        1,
        "securityRequirements should require bearer once"
    );

    // scheme 载荷为 http/bearer（与 AvaInstanceAuthenticator::security_scheme 一致）。
    let scheme = serde_json::to_value(&card.security_schemes["bearer"]).unwrap();
    let inner = scheme
        .get("httpAuthSecurityScheme")
        .unwrap_or_else(|| panic!("expected http security scheme payload, got {scheme}"));
    assert_eq!(inner.get("scheme").and_then(|v| v.as_str()), Some("bearer"));
}

#[test]
#[serial]
fn card_omits_security_when_anonymous() {
    let card = build_agent_card(&card_params(false));

    assert!(
        card.security_schemes.is_empty(),
        "anonymous mode must not declare securitySchemes"
    );
    assert!(
        card.security_requirements.is_empty(),
        "anonymous mode must not declare securityRequirements"
    );
}

/// 带 `metadata.sender` 的消息（对齐 client 侧 apply_sender 的序列化形状）。
fn message_with_sender(instance_id: &str, name: &str) -> Message {
    let metadata: buffa_types::google::protobuf::Struct =
        serde_json::from_value(serde_json::json!({
            "sender": { "instance_id": instance_id, "name": name },
        }))
        .unwrap();
    Message::builder()
        .role(Role::User)
        .message_id("m-sender".to_string())
        .parts(vec![Part::text("hi".to_string())])
        .metadata(metadata)
        .build()
}

#[test]
#[serial]
fn sender_from_metadata_reads_reported_identity() {
    let message = message_with_sender("inst-beta", "Beta");

    assert_eq!(
        sender_from_metadata(&message),
        Some(("inst-beta".to_string(), "Beta".to_string()))
    );
}

#[test]
#[serial]
fn sender_from_metadata_absent_or_incomplete_is_none() {
    let plain = Message::user_text("hi".to_string(), "m-1".to_string());
    assert_eq!(sender_from_metadata(&plain), None);

    // 只有 name 没有 instance_id：视为无效，不解析出身份。
    let metadata: buffa_types::google::protobuf::Struct =
        serde_json::from_value(serde_json::json!({
            "sender": { "name": "Beta" },
        }))
        .unwrap();
    let message = Message::builder()
        .role(Role::User)
        .message_id("m-2".to_string())
        .parts(vec![Part::text("hi".to_string())])
        .metadata(metadata)
        .build();
    assert_eq!(sender_from_metadata(&message), None);
}

#[test]
#[serial]
fn sender_tag_formats_source_line_and_skips_absent_identity() {
    let sender = Some(("inst-beta".to_string(), "Beta".to_string()));

    assert_eq!(
        sender_tag(sender.as_ref()),
        Some("[A2A 来源：Beta(inst-beta)]".to_string())
    );
    assert_eq!(sender_tag(None), None, "无身份时不注入来源标记");
}

#[test]
#[serial]
fn context_session_map_last_sender_roundtrip_and_backward_compat() {
    let dir = std::env::temp_dir().join(format!("ava_a2a_ctxmap_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("a2a_task_sessions.json");

    // 旧文件条目（无 last_sender 字段）：按 None 读入（向后兼容）。
    std::fs::write(
        &path,
        serde_json::to_vec(&serde_json::json!([
            { "key": "ctx-old", "session_id": "sess-old" }
        ]))
        .unwrap(),
    )
    .unwrap();
    let map = ContextSessionMap::load_at(path.clone());
    assert_eq!(map.get("ctx-old"), Some("sess-old".to_string()));

    // 新条目记录 sender 并落盘；重载后可读回。
    map.insert("ctx-new".to_string(), "sess-new".to_string());
    map.record_sender("ctx-new", "Alpha(inst-alpha)".to_string());
    assert_eq!(
        map.get("ctx-new"),
        Some("sess-new".to_string()),
        "record_sender must not disturb session id"
    );

    let entries = serde_json::from_slice::<std::vec::Vec<super::ContextSessionEntry>>(
        &std::fs::read(&path).unwrap(),
    )
    .unwrap();
    let new_entry = entries.iter().find(|e| e.key == "ctx-new").unwrap();
    assert_eq!(new_entry.last_sender.as_deref(), Some("Alpha(inst-alpha)"));
    assert_eq!(
        entries
            .iter()
            .find(|e| e.key == "ctx-old")
            .unwrap()
            .last_sender,
        None,
        "旧条目保持 None"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// —— 阶段 4：input-required 交互闭环 ——

/// 裁决载荷解析：`metadata.a2a_reply = {request_id, decision}`。
#[test]
#[serial]
fn a2a_reply_from_metadata_parses_reply_payload() {
    let metadata: buffa_types::google::protobuf::Struct =
        serde_json::from_value(serde_json::json!({
            "sender": { "instance_id": "inst-x", "name": "X" },
            "a2a_reply": { "request_id": "call-1", "decision": "approve" },
        }))
        .unwrap();
    let message = Message::builder()
        .role(Role::User)
        .message_id("m-1".to_string())
        .parts(vec![Part::text("go".to_string())])
        .metadata(metadata)
        .build();

    assert_eq!(
        a2a_reply_from_metadata(&message),
        Some(super::A2aReplyPayload {
            request_id: "call-1".to_string(),
            decision: "approve".to_string(),
        })
    );
}

/// 无裁决载荷 / 空 decision：不识别为续发（走普通文本轮次）。
#[test]
#[serial]
fn a2a_reply_from_metadata_absent_or_incomplete_is_none() {
    let plain = Message::user_text("hi".to_string(), "m-2".to_string());
    assert_eq!(a2a_reply_from_metadata(&plain), None);

    let metadata: buffa_types::google::protobuf::Struct =
        serde_json::from_value(serde_json::json!({
            "a2a_reply": { "request_id": "call-1", "decision": "" },
        }))
        .unwrap();
    let message = Message::builder()
        .role(Role::User)
        .message_id("m-3".to_string())
        .parts(vec![Part::text("hi".to_string())])
        .metadata(metadata)
        .build();
    assert_eq!(a2a_reply_from_metadata(&message), None);
}

/// 挂起条目 + 裁决 → 回填计划：审批 approve/deny 映射；提问取文本答案。
#[test]
#[serial]
fn plan_resume_maps_decisions_by_kind() {
    let approval = SuspendedInput {
        task_id: "t1".to_string(),
        session_id: "s1".to_string(),
        request_id: "call-1".to_string(),
        kind: InputKind::Approval,
        suspended_at: Instant::now(),
    };
    let question = SuspendedInput {
        kind: InputKind::Question,
        ..approval.clone()
    };

    assert_eq!(
        plan_resume(
            Some(&approval),
            &super::A2aReplyPayload {
                request_id: "call-1".to_string(),
                decision: "approve".to_string()
            }
        ),
        ResumePlan::ReplyApproval {
            request_id: "call-1".to_string(),
            approve: true
        }
    );
    assert_eq!(
        plan_resume(
            Some(&approval),
            &super::A2aReplyPayload {
                request_id: "call-1".to_string(),
                decision: "deny".to_string()
            }
        ),
        ResumePlan::ReplyApproval {
            request_id: "call-1".to_string(),
            approve: false
        }
    );
    assert_eq!(
        plan_resume(
            Some(&question),
            &super::A2aReplyPayload {
                request_id: "call-1".to_string(),
                decision: "红色".to_string()
            }
        ),
        ResumePlan::AnswerQuestion {
            request_id: "call-1".to_string(),
            answer: "红色".to_string()
        }
    );
    assert_eq!(
        plan_resume(
            None,
            &super::A2aReplyPayload {
                request_id: "call-1".to_string(),
                decision: "approve".to_string()
            }
        ),
        ResumePlan::NoPending
    );
}

/// 回填调用 mock：记录 (tool_call_id, decision) 调用并返回命中。
#[derive(Default)]
struct MemoryDecisionSink {
    approvals: std::sync::Mutex<Vec<(String, bool)>>,
    answers: std::sync::Mutex<Vec<(String, String)>>,
}

#[async_trait::async_trait]
impl A2aDecisionSink for MemoryDecisionSink {
    async fn reply_approval(&self, tool_call_id: &str, approve: bool) -> bool {
        self.approvals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((tool_call_id.to_string(), approve));
        true
    }

    async fn answer_question(&self, tool_call_id: &str, answer: String) -> bool {
        self.answers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((tool_call_id.to_string(), answer));
        true
    }
}

/// 续发裁决 → 经回填端口按 request_id 调用（approve / 提问答案两路）。
#[tokio::test]
#[serial]
async fn dispatch_backfill_calls_sink_with_planned_action() {
    let sink = MemoryDecisionSink::default();

    let ok = dispatch_backfill(
        &sink,
        &ResumePlan::ReplyApproval {
            request_id: "call-1".to_string(),
            approve: true,
        },
    )
    .await;
    assert!(ok);
    assert_eq!(
        sink.approvals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        vec![("call-1".to_string(), true)]
    );

    let ok = dispatch_backfill(
        &sink,
        &ResumePlan::AnswerQuestion {
            request_id: "call-2".to_string(),
            answer: "红色".to_string(),
        },
    )
    .await;
    assert!(ok);
    assert_eq!(
        sink.answers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        vec![("call-2".to_string(), "红色".to_string())]
    );

    // 无挂起条目：不产生回填调用。
    let ok = dispatch_backfill(&sink, &ResumePlan::NoPending).await;
    assert!(!ok);
}

/// 挂起登记表：过期条目被清扫移除，未过期保留。
#[test]
#[serial]
fn suspended_inputs_take_expired_only() {
    let registry = SuspendedInputs::default();
    let now = Instant::now();
    let fresh = SuspendedInput {
        task_id: "t-fresh".to_string(),
        session_id: "s".to_string(),
        request_id: "r1".to_string(),
        kind: InputKind::Approval,
        suspended_at: now,
    };
    let expired = SuspendedInput {
        task_id: "t-expired".to_string(),
        request_id: "r2".to_string(),
        suspended_at: now - INPUT_REQUIRED_TIMEOUT - Duration::from_secs(1),
        ..fresh.clone()
    };
    registry.insert("ctx-fresh".to_string(), fresh);
    registry.insert("ctx-expired".to_string(), expired);

    let taken = registry.take_expired(now);
    assert_eq!(taken.len(), 1, "仅过期条目被清扫");
    assert_eq!(taken[0].task_id, "t-expired");
    assert!(registry.remove("ctx-fresh").is_some(), "未过期条目保留");
    assert!(registry.remove("ctx-expired").is_none(), "过期条目已移除");
}

/// InputRequired metadata：`a2a_input = {request_id, kind}`（调用方续发键）。
#[test]
#[serial]
fn input_required_metadata_carries_request_id_and_kind() {
    let metadata = input_required_metadata("approval", "call-7");

    let json = serde_json::to_value(&metadata).unwrap();
    let input = json
        .get("a2a_input")
        .unwrap_or_else(|| panic!("expected metadata.a2a_input, got {json}"));
    assert_eq!(
        input.get("request_id").and_then(|v| v.as_str()),
        Some("call-7")
    );
    assert_eq!(input.get("kind").and_then(|v| v.as_str()), Some("approval"));
}

/// 审批追问文本：工具名 + 参数摘要（含截断）。
#[test]
#[serial]
fn approval_prompt_text_summarizes_tool_call() {
    let request =
        serde_json::from_value::<ava_harness::tools::PermissionRequest>(serde_json::json!({
            "tool_call_id": "call-1",
            "tool_name": "Bash",
            "arguments": { "command": "ls -la" },
            "reason": "写操作需要用户确认"
        }))
        .unwrap();
    let text = approval_prompt_text(&request);

    assert!(text.contains("Bash"), "{text}");
    assert!(text.contains("ls -la"), "{text}");
}

// —— 阶段 5：Artifact 交换 ——

use crate::session_run::PresentedFileRef;

/// 交付文件坐标（`Present` 工具宣告形状）。
fn file_ref(display: &str, path: &str, description: Option<&str>) -> PresentedFileRef {
    PresentedFileRef {
        path: path.to_string(),
        display: display.to_string(),
        description: description.map(String::from),
    }
}

/// 产物构造：交付文件优先（每文件一个 Artifact，id/name/text 按坐标推导）；
/// 有交付物时不再兜底 final-response。
#[test]
#[serial]
fn build_artifacts_prefers_deliverable_files() {
    let files = vec![
        file_ref("docs/report.md", "C:/ws/docs/report.md", Some("分析报告")),
        file_ref("out.bin", "C:/ws/out.bin", None),
    ];
    let artifacts = build_artifacts("task-1", &files, "最终回复");

    assert_eq!(artifacts.len(), 2);
    assert_eq!(artifacts[0].artifact_id, "a2a-task-1-0");
    assert_eq!(artifacts[0].name, "report.md");
    assert_eq!(
        artifacts[0].parts[0].get_text(),
        Some("docs/report.md：分析报告（C:/ws/docs/report.md）")
    );
    assert_eq!(artifacts[1].artifact_id, "a2a-task-1-1");
    assert_eq!(artifacts[1].name, "out.bin");
    assert_eq!(
        artifacts[1].parts[0].get_text(),
        Some("out.bin（C:/ws/out.bin）")
    );
}

/// 兜底：无交付文件时以最终回复文本构造单个 final-response artifact。
#[test]
#[serial]
fn build_artifacts_falls_back_to_final_response() {
    let artifacts = build_artifacts("task-1", &[], "已完成分析");

    assert_eq!(artifacts.len(), 1);
    assert_eq!(artifacts[0].artifact_id, "a2a-task-1-final");
    assert_eq!(artifacts[0].name, "final-response");
    assert_eq!(artifacts[0].parts[0].get_text(), Some("已完成分析"));
}

/// 产出为空（无交付文件且无回复）：不构造产物（不广播，与现状兼容）。
#[test]
#[serial]
fn build_artifacts_empty_when_no_output() {
    assert!(build_artifacts("task-1", &[], "").is_empty());
}

/// 记录 artifact 事件的订阅桩（官方 `Subscriber` 端口，单必需方法）。
struct RecordingArtifactSink(
    std::sync::Arc<std::sync::Mutex<Vec<ava_a2a::TaskArtifactUpdateEvent>>>,
);

#[async_trait::async_trait]
impl ava_a2a::Subscriber<ava_a2a::TaskArtifactUpdateEvent> for RecordingArtifactSink {
    async fn on_update(
        &self,
        update: ava_a2a::TaskArtifactUpdateEvent,
    ) -> Result<(), ava_a2a::A2AError> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(update);
        Ok(())
    }
}

/// 广播：每产物一帧 `TaskArtifactUpdateEvent`（lastChunk=true、kind 正确）；
/// 空产物不产生新帧（与现状兼容）。
#[tokio::test]
#[serial]
async fn broadcast_artifacts_emits_last_chunk_events_and_skips_empty() {
    let streaming = ava_a2a::InMemoryStreamingHandler::new();
    let recorded = std::sync::Arc::new(std::sync::Mutex::new(Vec::<
        ava_a2a::TaskArtifactUpdateEvent,
    >::new()));
    streaming
        .add_artifact_subscriber("task-9", Box::new(RecordingArtifactSink(recorded.clone())))
        .await
        .unwrap();

    let artifacts = build_artifacts(
        "task-9",
        &[file_ref("docs/a.md", "/ws/docs/a.md", None)],
        "回复",
    );
    broadcast_artifacts(&streaming, "task-9", "ctx-9", artifacts).await;
    broadcast_artifacts(&streaming, "task-9", "ctx-9", Vec::new()).await;

    let events = recorded
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(events.len(), 1, "空产物不得广播");
    assert_eq!(events[0].task_id, "task-9");
    assert_eq!(events[0].context_id, "ctx-9");
    assert_eq!(events[0].kind, "artifact-update");
    assert_eq!(events[0].last_chunk, Some(true));
    assert_eq!(events[0].artifact.artifact_id, "a2a-task-9-0");
}

// —— 阶段 6 P1：skills 路由（接收侧解析 / 注入）——

/// `metadata.skill` 解析：有值取 trim；缺失 / 空白 → None（行为不变）。
#[test]
#[serial]
fn skill_from_metadata_extracts_routing_target() {
    let routed = ava_a2a::with_skill_metadata(
        Message::user_text("分析代码".to_string(), "m-1".to_string()),
        " pdf-export ",
    );
    assert_eq!(skill_from_metadata(&routed), Some("pdf-export".to_string()));

    let plain = Message::user_text("分析代码".to_string(), "m-2".to_string());
    assert_eq!(skill_from_metadata(&plain), None);
    assert_eq!(
        skill_from_metadata(&ava_a2a::with_skill_metadata(plain, "  ")),
        None
    );
}

/// 技能路由前缀：命中本地技能（工作区 `.ava/skills`）→ 注入路由标记与
/// frontmatter 说明；未命中 → None（行为不变）。
#[test]
#[serial]
fn skill_route_prefix_injects_matched_skill_description() {
    use std::fs;

    let root = std::env::temp_dir().join(format!("ava_a2a_skill_route_{}", std::process::id()));
    let skill_dir = root.join(".ava").join("skills").join("review");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: review\ndescription: Review code changes.\n---\n\nbody",
    )
    .unwrap();

    let prefix =
        skill_route_prefix("review", &root, Some(root.to_str().unwrap())).expect("命中应注入");
    assert!(prefix.contains("[A2A 技能路由：review]"), "{prefix}");
    assert!(prefix.contains("Review code changes."), "{prefix}");

    // 未命中（不存在 / 空白工作区）→ None，行为不变。
    assert!(skill_route_prefix("missing", &root, Some(root.to_str().unwrap())).is_none());
    assert!(skill_route_prefix("review", &root, Some("  ")).is_none());
    assert!(skill_route_prefix("review", &root, None).is_none());

    let _ = fs::remove_dir_all(&root);
}

// —— 阶段 6 P1：卡签名（ava 侧签发 + 官方 signatures 字段承载）——

use ava_a2a::signing::{card_signature_status, CardSignatureStatus, CardSigner, SIGNING_KEY_FILE};

/// 测试局部 base64url 解码（无填充）。
fn b64url_decode_test(input: &str) -> Vec<u8> {
    let mut acc = 0_u32;
    let mut bits = 0_u32;
    let mut out = Vec::new();
    for c in input.chars() {
        let v = match c {
            'A'..='Z' => c as u32 - 'A' as u32,
            'a'..='z' => c as u32 - 'a' as u32 + 26,
            '0'..='9' => c as u32 - '0' as u32 + 52,
            '-' => 62,
            '_' => 63,
            _ => continue,
        };
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

/// agent_card 签发：卡片带 signatures（kid=实例 id 前 8 字符），三态 verified。
#[test]
#[serial]
fn agent_card_signs_with_embedded_jws() {
    let dir = std::env::temp_dir().join(format!("ava_server_card_sign_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // kid 约定与 ServerA2aHandler::new 一致：实例 id 前 8 字符。
    let kid: String = "inst-9876-xyz".chars().take(8).collect();
    let signer = CardSigner::load_or_generate(&dir.join(SIGNING_KEY_FILE), kid).unwrap();

    let params = AgentCardParams {
        name: "实例甲".to_string(),
        description: "描述".to_string(),
        endpoint: "http://127.0.0.1:8765".to_string(),
        capabilities: AgentCapabilities::default(),
        skills: Vec::new(),
        auth_required: false,
    };
    let signed = signer.sign_card(&build_agent_card(&params));
    assert_eq!(signed.signatures.len(), 1);

    let value = serde_json::to_value(&signed).unwrap();
    assert_eq!(card_signature_status(&value), CardSignatureStatus::Verified);
    let protected = value["signatures"][0]["protected"].as_str().unwrap();
    let header: serde_json::Value = serde_json::from_slice(&b64url_decode_test(protected)).unwrap();
    assert_eq!(header["kid"], "inst-987");
    assert_eq!(header["alg"], "EdDSA");

    let _ = std::fs::remove_dir_all(&dir);
}

// —— 阶段 6 P2：REST 双传输 / extended agent card / push notification ——

use ava_a2a::{
    AsyncTaskLifecycle, InMemoryTaskStorage, JsonRpcAdapter, SimpleAgentInfo,
    TaskPushNotificationConfig, TaskStatusUpdateEvent,
};

/// REST 回环桩 handler：与 `ServerA2aHandler::process_message` 同形的最小编排
/// （任务不存在则创建 → 置 Working 返回），业务无关。
struct StubMessageHandler {
    storage: InMemoryTaskStorage,
}

#[async_trait::async_trait]
impl ava_a2a::AsyncMessageHandler for StubMessageHandler {
    async fn process_message(
        &self,
        task_id: &str,
        message: &Message,
        _ctx: &ava_a2a::RequestContext,
    ) -> Result<ava_a2a::Task, ava_a2a::A2AError> {
        let tid = task_id.parse()?;
        let cid = if message.context_id.is_empty() {
            ava_a2a::ContextId::generate()
        } else {
            message.context_id.parse()?
        };
        if !self.storage.exists(&tid).await? {
            self.storage.create(&tid, &cid).await?;
        }
        self.storage
            .update_status(&tid, ava_a2a::TaskState::Working, Some(message.clone()))
            .await
    }
}

/// 组装与 main.rs 同构的双传输路由（JSON-RPC + REST 挂同一 adapter）。
fn dual_transport_app() -> axum::Router {
    let storage = InMemoryTaskStorage::new();
    let adapter = std::sync::Arc::new(JsonRpcAdapter::new(
        StubMessageHandler {
            storage: storage.clone(),
        },
        storage.clone(),
        storage,
        SimpleAgentInfo::new("stub".to_string(), "http://127.0.0.1:1/a2a".to_string()),
    ));
    ava_a2a::jsonrpc_router(adapter.clone()).merge(ava_a2a::rest_router(adapter))
}

/// oneshot 发请求并解析 JSON 响应体（路由挂载 + 端点回环，不起真实 HTTP 服务器）。
async fn request_json(
    app: axum::Router,
    method: axum::http::Method,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (axum::http::StatusCode, serde_json::Value) {
    use tower::util::ServiceExt;
    let builder = axum::http::Request::builder().method(method).uri(uri);
    let request = match body {
        Some(value) => builder
            .header("content-type", "application/json")
            .body(axum::body::Body::from(value.to_string()))
            .unwrap(),
        None => builder.body(axum::body::Body::empty()).unwrap(),
    };
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

/// REST 双传输：`POST /message:send` 裸 ProtoJSON 回环（无 JSON-RPC envelope），
/// 与 JSON-RPC `/a2a` 同一 adapter 承载。
#[tokio::test]
#[serial]
async fn rest_router_message_send_roundtrip() {
    let (status, body) = request_json(
        dual_transport_app(),
        axum::http::Method::POST,
        "/message:send",
        Some(serde_json::json!({
            "message": {
                "messageId": "m-rest-1",
                "role": "ROLE_USER",
                "parts": [{ "text": "hi" }],
            },
        })),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "REST body: {body}");
    // 裸 ProtoJSON：result 直接是 SendMessageResponse（`{"task": …}`），无 envelope。
    assert!(body.get("error").is_none(), "unexpected error body: {body}");
    let state = body["task"]["status"]["state"].as_str().unwrap_or_default();
    assert!(
        state.contains("WORKING"),
        "expected working task, got {body}"
    );
}

/// REST push config CRUD 回环：`/tasks/{id}/pushNotificationConfigs` 创建 /
/// 列表回读 / 删除（InMemoryTaskStorage 承载的官方多配置面）。
#[tokio::test]
#[serial]
async fn rest_router_push_config_crud_roundtrip() {
    let app = dual_transport_app();
    let task_id = "11111111-2222-3333-4444-555555555555";
    let hook_url = format!("http://127.0.0.1:9/hook-{task_id}");

    let (status, created) = request_json(
        app.clone(),
        axum::http::Method::POST,
        &format!("/tasks/{task_id}/pushNotificationConfigs"),
        Some(serde_json::json!({ "url": hook_url, "token": "tok-rest" })),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "create body: {created}");

    let (status, listed) = request_json(
        app.clone(),
        axum::http::Method::GET,
        &format!("/tasks/{task_id}/pushNotificationConfigs"),
        None,
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "list body: {listed}");
    assert_eq!(listed["configs"][0]["url"], hook_url, "url 应回读一致");
    assert_eq!(listed["configs"][0]["token"], "tok-rest");

    let (status, deleted) = request_json(
        app.clone(),
        axum::http::Method::DELETE,
        &format!("/tasks/{task_id}/pushNotificationConfigs/cfg-1"),
        None,
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "delete body: {deleted}");

    let (status, listed_after) = request_json(
        app,
        axum::http::Method::GET,
        &format!("/tasks/{task_id}/pushNotificationConfigs"),
        None,
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    // proto3 JSON：空 repeated 可省略（body 为 {}）或输出空数组，两者皆视为已删。
    assert!(
        listed_after["configs"].as_array().is_none_or(Vec::is_empty),
        "删除后 configs 应为空：{listed_after}"
    );
}

/// REST extended card 端点接线：SDK 默认 AgentInfoProvider 未配置扩展卡时
/// 官方错误 `AuthenticatedExtendedCardNotConfigured` → HTTP 412。
#[tokio::test]
#[serial]
async fn rest_extended_card_unconfigured_returns_412() {
    let (status, body) = request_json(
        dual_transport_app(),
        axum::http::Method::GET,
        "/extendedAgentCard",
        None,
    )
    .await;
    assert_eq!(
        status,
        axum::http::StatusCode::PRECONDITION_FAILED,
        "{body}"
    );
}

/// push webhook 回环：登记 config（token 可选 Bearer 头）→ 注册表 notify_status
/// → 本地 axum 挂钩收到事件体（SDK HttpPushNotificationSender 真投递）。
#[tokio::test]
#[serial]
async fn push_webhook_posts_event_with_bearer_token() {
    use ava_a2a::AsyncNotificationManagerExt;

    let (tx, rx) = tokio::sync::oneshot::channel::<(String, String)>();
    // axum Handler 要求可多次调用：Sender 收进 Mutex<Option<_>>，单发后取走。
    let tx = std::sync::Arc::new(tokio::sync::Mutex::new(Some(tx)));
    let hook = axum::Router::new().route(
        "/hook",
        axum::routing::post(move |headers: axum::http::HeaderMap, body: String| {
            let tx = tx.clone();
            async move {
                let auth = headers
                    .get(axum::http::header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                if let Some(sender) = tx.lock().await.take() {
                    let _ = sender.send((auth, body));
                }
                axum::http::StatusCode::OK
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, hook).await;
    });

    let storage = InMemoryTaskStorage::new();
    let config: TaskPushNotificationConfig = serde_json::from_value(serde_json::json!({
        "taskId": "task-push-1",
        "url": format!("http://127.0.0.1:{port}/hook"),
        "token": "tok-1",
    }))
    .unwrap();
    storage.set_validated(&config).await.unwrap();

    let event = TaskStatusUpdateEvent {
        task_id: "task-push-1".to_string(),
        context_id: "ctx-push-1".to_string(),
        kind: "status-update".to_string(),
        status: ava_a2a::TaskStatus::new(ava_a2a::TaskState::Completed, None),
        metadata: None,
    };
    storage
        .push_notifier()
        .notify_status("task-push-1", &event)
        .await
        .unwrap();

    let (auth, body) = tokio::time::timeout(Duration::from_secs(10), rx)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(auth, "Bearer tok-1", "config.token 应作为 Bearer 头");
    assert!(body.contains("task-push-1"), "webhook body: {body}");
    assert!(body.contains("TASK_STATE_COMPLETED"), "终态事件体: {body}");
}

/// 卡片能力声明：pushNotifications 与 extendedAgentCard 由装配恒定提供
/// （端点始终装配，与 streaming 同为服务端实际能力）。
#[test]
#[serial]
fn card_declares_push_and_extended_capabilities() {
    let card = build_agent_card(&card_params(false));
    let caps = card
        .capabilities
        .as_option()
        .unwrap_or_else(|| panic!("capabilities should always be set"));
    assert!(caps.push_notifications(), "pushNotifications 应声明为 true");
    assert!(
        caps.extended_agent_card(),
        "extendedAgentCard 应声明为 true"
    );
}

/// AvaAgentInfo：基础卡与认证扩展卡同源（闭包现取），扩展卡承载能力声明。
#[tokio::test]
#[serial]
async fn ava_agent_info_serves_same_card_for_base_and_extended() {
    use ava_a2a::AgentInfoProvider;

    let info = super::AvaAgentInfo::new(|| build_agent_card(&card_params(false)));
    let base = info.get_agent_card().await.unwrap();
    let extended = info.get_authenticated_extended_card().await.unwrap();
    assert_eq!(base.name, extended.name, "扩展卡与基础卡同源");
    let caps = extended
        .capabilities
        .as_option()
        .unwrap_or_else(|| panic!("capabilities should always be set"));
    assert!(caps.push_notifications());
    assert!(caps.extended_agent_card());
}

// —— 阶段 6 P2 补充：webhook JWT 安全层（JwtPushNotifier）——

use ava_a2a::push::JwtPushNotifier;
use ava_a2a::{AsyncNotificationManagerExt, AsyncPushNotifier};

/// 本地 webhook 挂钩：捕获 Authorization 头与请求体（单发）。
async fn spawn_capture_hook() -> (u16, tokio::sync::oneshot::Receiver<(String, String)>) {
    let (tx, rx) = tokio::sync::oneshot::channel::<(String, String)>();
    let tx = std::sync::Arc::new(tokio::sync::Mutex::new(Some(tx)));
    let hook = axum::Router::new().route(
        "/hook",
        axum::routing::post(move |headers: axum::http::HeaderMap, body: String| {
            let tx = tx.clone();
            async move {
                let auth = headers
                    .get(axum::http::header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                if let Some(sender) = tx.lock().await.take() {
                    let _ = sender.send((auth, body));
                }
                axum::http::StatusCode::OK
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, hook).await;
    });
    (port, rx)
}

async fn register_config(storage: &ava_a2a::InMemoryTaskStorage, url: &str, token: &str) {
    let config: TaskPushNotificationConfig = serde_json::from_value(serde_json::json!({
        "taskId": "task-jwt-1",
        "url": url,
        "token": token,
    }))
    .unwrap();
    storage.set_validated(&config).await.unwrap();
}

fn sample_status_event() -> TaskStatusUpdateEvent {
    TaskStatusUpdateEvent {
        task_id: "task-jwt-1".to_string(),
        context_id: "ctx-jwt-1".to_string(),
        kind: "status-update".to_string(),
        status: ava_a2a::TaskStatus::new(ava_a2a::TaskState::Completed, None),
        metadata: None,
    }
}

/// JWT 投递回环：JwtPushNotifier 经 JWKS 密钥签发 3 段式 JWT 作 Bearer，
/// claims 含 iss(实例 id)/aud(config.url)/taskId。
#[tokio::test]
#[serial]
async fn jwt_push_notifier_sends_bearer_jwt_with_claims() {
    let (port, rx) = spawn_capture_hook().await;
    let url = format!("http://127.0.0.1:{port}/hook");

    let storage = ava_a2a::InMemoryTaskStorage::new();
    register_config(&storage, &url, "fallback-token").await;

    let dir = std::env::temp_dir().join(format!("ava_server_jwt_hook_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let signer = CardSigner::load_or_generate(&dir.join(SIGNING_KEY_FILE), "inst-jwt1").unwrap();

    let notifier = JwtPushNotifier::new(
        storage.clone(),
        Some(signer.clone()),
        "11111111-2222-3333-4444-555555555555",
    );
    notifier
        .notify_status("task-jwt-1", &sample_status_event())
        .await
        .unwrap();

    let (auth, body) = tokio::time::timeout(Duration::from_secs(10), rx)
        .await
        .unwrap()
        .unwrap();
    let token = auth.strip_prefix("Bearer ").expect("应为 Bearer 头");
    let segments: Vec<&str> = token.split('.').collect();
    assert_eq!(segments.len(), 3, "应为 3 段式 JWT：{token}");
    let claims: serde_json::Value = {
        let payload = b64url_decode_test(segments[1]);
        serde_json::from_slice(&payload).unwrap()
    };
    assert_eq!(claims["iss"], "11111111-2222-3333-4444-555555555555");
    assert_eq!(claims["aud"], url);
    assert_eq!(claims["taskId"], "task-jwt-1");
    assert!(body.contains("task-jwt-1"), "webhook body: {body}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// fail-open：signer 缺失（密钥设施不可用）时回退 `config.token` Bearer，
/// webhook 本体不阻断。
#[tokio::test]
#[serial]
async fn jwt_push_notifier_falls_back_to_config_token_without_signer() {
    let (port, rx) = spawn_capture_hook().await;
    let url = format!("http://127.0.0.1:{port}/hook");

    let storage = ava_a2a::InMemoryTaskStorage::new();
    register_config(&storage, &url, "fallback-token").await;

    let notifier = JwtPushNotifier::new(storage.clone(), None, "inst-x");
    notifier
        .notify_status("task-jwt-1", &sample_status_event())
        .await
        .unwrap();

    let (auth, _) = tokio::time::timeout(Duration::from_secs(10), rx)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        auth, "Bearer fallback-token",
        "无 signer 应回退 config.token"
    );
}
