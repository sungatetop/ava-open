#![allow(deprecated)]
//! `sessions` 模块的单元测试（sessions/mod.rs 的 `tests` 子模块）。

use super::prompt::{mention_injection, plugin_mention_unavailable};
use super::*;
use crate::acp::permissions::DenyApprover;
use crate::utils::parse_subagent_result;
use ava_harness::tools::ports::{DirectoryRequester, PlanApprover, QuestionAsker};
use serial_test::serial;

#[test]
#[serial]
fn parse_subagent_result_supports_both_contracts() {
    // DelegateToExpert：顶层 {output, agentId}。
    let top: serde_json::Value =
        serde_json::json!({"agent": "ceo", "output": "你好", "agentId": "id-top"});
    assert_eq!(
        parse_subagent_result(&top),
        Some(("id-top".to_string(), "你好".to_string()))
    );

    // SpawnAgent：数组 {"results":[{output, agentId}]}，取首个结果。
    let wrapped: serde_json::Value = serde_json::json!({
        "results": [
            {"output": "done", "agentId": "id-arr"},
            {"output": "other", "agentId": "id-arr2"}
        ]
    });
    assert_eq!(
        parse_subagent_result(&wrapped),
        Some(("id-arr".to_string(), "done".to_string()))
    );

    // 缺 agentId：返回 None（历史反查无从进行）。
    assert_eq!(
        parse_subagent_result(&serde_json::json!({"output": "x"})),
        None
    );
}

fn def() -> ava_toolkit::ExpertDef {
    ava_toolkit::ExpertDef {
        id: "expert".into(),
        agent_type: "expert".into(),
        agent_name: "测试专家".into(),
        agent_role: "测试工程师".into(),
        agent_background: "擅长测试。".into(),
        traits: vec![],
        domain: None,
        avatar: None,
        skills: vec!["rust".into()],
        tools: vec![],
        when_to_use: None,
        source: ava_toolkit::ExpertSource::User,
    }
}

fn mention(r#type: &str, name: &str, id: &str) -> MentionInput {
    MentionInput {
        r#type: r#type.into(),
        name: name.into(),
        id: id.into(),
    }
}

#[test]
#[serial]
fn mention_injection_agent_routing() {
    let text = mention_injection(Some(&def()), &mention("agent_id", "测试专家", "expert"));
    let t = text.unwrap();
    assert!(t.contains("MANDATORY ROUTING RULE"));
    assert!(t.contains("DelegateToExpert"));
    assert!(t.contains("agent_type=\"expert\""));
    assert!(t.contains("测试专家"));
}

#[test]
#[serial]
fn mention_injection_agent_unavailable() {
    let text = mention_injection(None, &mention("agent_id", "未知", "nope"));
    let t = text.unwrap();
    assert!(t.contains("不可用"));
    assert!(!t.contains("MANDATORY"));
}

#[test]
#[serial]
fn agent_frontmatter_hooks_merges_workspace_agents() {
    let dir = std::env::temp_dir().join(format!("ava_agent_hooks_{}", std::process::id()));
    let agents = dir.join(".ava").join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("reviewer.md"),
        "---\nname: reviewer\ndescription: Review code.\nhooks:\n  PreToolUse:\n    - matcher: Write\n      hooks:\n        - type: command\n          command: guard.sh\n---\nprompt",
    )
    .unwrap();
    let cfg = super::registry::agent_frontmatter_hooks(&dir);
    assert!(cfg.contains_key(&ava_harness::hooks::HookEvent::PreToolUse));
    assert_eq!(cfg[&ava_harness::hooks::HookEvent::PreToolUse].len(), 1);
    assert_eq!(
        cfg[&ava_harness::hooks::HookEvent::PreToolUse][0]
            .matcher
            .as_deref(),
        Some("Write")
    );
    // 无 agents 目录 → 空配置。
    let empty = std::env::temp_dir().join(format!("ava_agent_hooks_empty_{}", std::process::id()));
    assert!(super::registry::agent_frontmatter_hooks(&empty).is_empty());
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&empty).ok();
}

#[test]
#[serial]
fn mention_injection_skill() {
    let text = mention_injection(None, &mention("skill", "rust", "rust"));
    let t = text.unwrap();
    assert!(t.contains("#rust"));
    assert!(t.contains("优先使用该技能"));
}

#[test]
#[serial]
fn mention_injection_unknown_type_is_none() {
    assert!(mention_injection(None, &mention("peer_id", "x", "x")).is_none());
}

#[test]
#[serial]
fn plugin_mention_unavailable_mentions_token_and_ignores() {
    let text = plugin_mention_unavailable("com.ava.finance-research-zh");
    assert!(text.contains("#Plugin:{com.ava.finance-research-zh}"));
    assert!(text.contains("不可用"));
    assert!(text.contains("忽略"));
}

#[test]
#[serial]
fn session_meta_agent_type_back_compat_and_round_trip() {
    // 旧 sessions_meta.json 无 agent_type 字段 → 反序列化为 None（无损兼容）。
    let old = r#"{
            "title": "t", "workspace_id": "w", "workspace_path": "p",
            "session_type": "chat", "updated_at": "2026-09-07T00:00:00Z"
        }"#;
    let meta: SessionMeta = serde_json::from_str(old).unwrap();
    assert_eq!(
        meta,
        SessionMeta {
            title: "t".into(),
            workspace_id: "w".into(),
            workspace_path: "p".into(),
            session_type: "chat".into(),
            updated_at: "2026-09-07T00:00:00Z".into(),
            agent_type: None,
            model_selection: None,
            parent_session_id: None,
        }
    );
    // 显式绑定 → 往返保持。
    let bound = r#"{ "title": "t", "workspace_id": "w", "workspace_path": "p",
            "session_type": "chat", "updated_at": "x", "agent_type": "expert" }"#;
    let meta: SessionMeta = serde_json::from_str(bound).unwrap();
    assert_eq!(meta.agent_type.as_deref(), Some("expert"));
}

#[test]
#[serial]
fn session_meta_parent_session_id_back_compat_and_round_trip() {
    // 旧 sessions_meta.json 无 parent_session_id 字段 → 反序列化为 None（无损兼容）。
    let old = r#"{
            "title": "t", "workspace_id": "w", "workspace_path": "p",
            "session_type": "chat", "updated_at": "x"
        }"#;
    let meta: SessionMeta = serde_json::from_str(old).unwrap();
    assert_eq!(meta.parent_session_id, None);
    // 派发来源（butler worker 标记，D3）→ 往返保持。
    let bound = r#"{ "title": "t", "workspace_id": "w", "workspace_path": "p",
            "session_type": "chat", "updated_at": "x",
            "parent_session_id": "butler-1" }"#;
    let meta: SessionMeta = serde_json::from_str(bound).unwrap();
    assert_eq!(meta.parent_session_id.as_deref(), Some("butler-1"));
}

#[test]
#[serial]
fn session_meta_model_selection_back_compat_and_round_trip() {
    // 旧 sessions_meta.json 无 model_selection 字段 → 反序列化为 None（无损兼容）。
    let old = r#"{
            "title": "t", "workspace_id": "w", "workspace_path": "p",
            "session_type": "chat", "updated_at": "2026-09-07T00:00:00Z"
        }"#;
    let meta: SessionMeta = serde_json::from_str(old).unwrap();
    assert_eq!(meta.model_selection, None);
    // 显式选择（{provider}:{model_id} 全量 id）→ 往返保持。
    let selected = r#"{ "title": "t", "workspace_id": "w", "workspace_path": "p",
            "session_type": "chat", "updated_at": "x", "model_selection": "local:Qwen3.8-27B" }"#;
    let meta: SessionMeta = serde_json::from_str(selected).unwrap();
    assert_eq!(meta.model_selection.as_deref(), Some("local:Qwen3.8-27B"));
}

#[test]
#[serial]
fn archive_store_persists_independently_of_meta_cache() {
    let dir = std::env::temp_dir().join(format!("ava_archive_store_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let store = super::archive_store::ArchiveStore::new(&dir);

    // 初始无归档。
    assert!(store.load().is_empty());

    // 归档 → 落盘 → 重新构造读取（模拟重启）。
    store.archive("s1", "1795617410000".to_string());
    let reopened = super::archive_store::ArchiveStore::new(&dir);
    assert_eq!(
        reopened.load().get("s1").map(String::as_str),
        Some("1795617410000")
    );

    // 幂等：重复归档不改变时间。
    reopened.archive("s1", "9999".to_string());
    assert_eq!(
        reopened.load().get("s1").map(String::as_str),
        Some("1795617410000")
    );

    // 取消归档 → 移除。
    reopened.unarchive("s1");
    assert!(reopened.load().is_empty());

    // 归档文件真正损坏（截断）时拒绝写回（原文件保持原样，不丢全部归档状态）。
    std::fs::write(dir.join("sessions_archive.json"), b"{\"s1\":").unwrap();
    let broken = super::archive_store::ArchiveStore::new(&dir);
    broken.archive("s2", "1".to_string());
    let raw = std::fs::read(dir.join("sessions_archive.json")).unwrap();
    assert_eq!(raw, b"{\"s1\":", "损坏文件不得被覆盖");

    // BOM 污染不算损坏：剥离后能解析即允许写回。
    std::fs::write(dir.join("sessions_archive.json"), b"\xEF\xBB\xBF{}").unwrap();
    let bom = super::archive_store::ArchiveStore::new(&dir);
    bom.archive("s3", "2".to_string());
    assert_eq!(
        bom.load().get("s3").map(String::as_str),
        Some("2"),
        "BOM 文件应可正常写入"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ── 群会话场景化注册（RegistryScope::GroupChat）─────────────────────────

use ava_providers::error::Result as PResult;
use ava_providers::provider::{EventStream, ProviderKind};
use ava_providers::types::{MessageRequest, MessageResponse, StreamEvent, Usage};
use ava_toolkit::{ExpertDef, ExpertInput, ExpertSource};

struct MockProvider;

#[async_trait::async_trait]
impl Provider for MockProvider {
    async fn send_message(
        &self,
        _req: &MessageRequest,
        _on_retry: Option<ava_providers::RetryListener<'_>>,
    ) -> PResult<MessageResponse> {
        Ok(MessageResponse {
            model: "mock".into(),
            content: vec![],
            usage: Usage::default(),
            stop_reason: Some("end_turn".into()),
            request_id: None,
        })
    }

    async fn stream_message(
        &self,
        _req: &MessageRequest,
        _on_retry: Option<ava_providers::RetryListener<'_>>,
    ) -> PResult<EventStream> {
        Ok(Box::new(futures_util::stream::empty::<
            Result<StreamEvent, ava_providers::error::ApiError>,
        >()))
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::OpenAiCompatible
    }
}

struct NoExperts;
impl ExpertAgentStore for NoExperts {
    fn list(&self, _source: Option<ExpertSource>) -> Vec<ExpertDef> {
        vec![]
    }
    fn get(&self, _agent_type: &str) -> Option<ExpertDef> {
        None
    }
    fn search(&self, _query: &str) -> Vec<ExpertDef> {
        vec![]
    }
    fn create(&self, _input: ExpertInput) -> Result<ExpertDef, String> {
        Err("test stub".into())
    }
}

/// 单专家存储桩：仅注册 `expert-1`，供 set_agent 的广场专家校验路径使用。
struct OneExpert;
impl ExpertAgentStore for OneExpert {
    fn list(&self, _source: Option<ExpertSource>) -> Vec<ExpertDef> {
        vec![self.get("expert-1").unwrap()]
    }
    fn get(&self, agent_type: &str) -> Option<ExpertDef> {
        (agent_type == "expert-1").then(|| ExpertDef {
            id: "expert-1".into(),
            agent_type: "expert-1".into(),
            agent_name: "专家一".into(),
            agent_role: "测试工程师".into(),
            agent_background: "擅长测试。".into(),
            traits: vec![],
            domain: None,
            avatar: None,
            skills: vec![],
            tools: vec![],
            when_to_use: None,
            source: ExpertSource::User,
        })
    }
    fn search(&self, _query: &str) -> Vec<ExpertDef> {
        vec![]
    }
    fn create(&self, _input: ExpertInput) -> Result<ExpertDef, String> {
        Err("test stub".into())
    }
}

struct NoAsk;
#[async_trait::async_trait]
impl QuestionAsker for NoAsk {
    async fn ask(
        &self,
        _message: &str,
        _schema: &serde_json::Value,
        _tool_call_id: &str,
    ) -> String {
        "跳过".into()
    }
}

struct NoDir;
#[async_trait::async_trait]
impl DirectoryRequester for NoDir {
    async fn request(&self, _reason: &str, _path: &str, _writable: bool) -> bool {
        false
    }
}

struct NoPlan;
#[async_trait::async_trait]
impl PlanApprover for NoPlan {
    async fn approve(&self, _plan: &str) -> ava_harness::tools::ports::PlanDecision {
        ava_harness::tools::ports::PlanDecision::rejected(None)
    }
}

/// 离线最小 SessionService：mock provider + 空专家存储，不发起任何网络调用
/// （DuckDuckGo 探测快速失败跳过）。
///
/// `pub(crate)`：其他模块的测试装配需要包住它的服务（如 butler 团队工具要构造
/// `AgentTeamService`，而该服务的只读路径用不到引擎能力）。
pub(crate) fn test_service(name: &str) -> Arc<SessionService> {
    Arc::new(test_service_value(name, Arc::new(NoExperts)))
}

/// 测试专用 public 分区：显式构造（不依赖进程级当前用户），与 `test_service`
/// 的临时数据目录配套。
fn public_partition(svc: &SessionService) -> ava_harness::transcript::UserPartition {
    ava_harness::transcript::UserPartition::public(&svc.data_dir)
}

/// 非包装版本：调用方可经 builder 追加装配（如 `.with_memory(...)`）后再包 Arc；
/// 专家存储可注入（`OneExpert` 供 set_agent 绑定校验路径）。
fn test_service_value(name: &str, experts: Arc<dyn ExpertAgentStore>) -> SessionService {
    let dir =
        std::env::temp_dir().join(format!("ava_sessions_scope_{}_{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let ws = dir.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let mut router = ProviderRouter::new();
    let rec = crate::providers::ModelRecord {
        id: "test:mock".into(),
        provider_name: "test".into(),
        model_id: "mock".into(),
        display_name: "mock".into(),
        base_url: Some("http://127.0.0.1:59999".into()),
        protocol: None,
        kind: "chat".into(),
        entry: crate::providers::entry_from_input("test", "mock".to_string(), None, None),
        source: "manual".into(),
        enabled: true,
        last_test_ok: None,
        last_test_at: None,
    };
    router.register_route_model(rec, Arc::new(MockProvider));
    SessionService::new(
        dir.clone(),
        crate::seat::SeatSlot::new(),
        &ava_harness::transcript::UserPartition::public(&dir),
        ws.clone(),
        Arc::new(std::sync::Mutex::new(router)),
        vec![],
        None,
        Arc::new(DenyApprover),
        Arc::new(NoAsk),
        Arc::new(NoDir),
        Arc::new(NoPlan),
        "test:mock".into(),
        experts,
        Arc::new(McpManager::new(&ws, false)),
        Arc::new(crate::plugins::PluginManager::new(&dir, &ws)),
        None,
        None,
        Arc::new(std::sync::Mutex::new(
            crate::trust::WorkspaceTrustStore::new(&dir)
                .unwrap_or_else(|e| panic!("trust init failed: {e}")),
        )),
    )
}

fn test_group_service(dir: &Path) -> Arc<GroupChatService> {
    let (tx, _rx) = broadcast::channel(64);
    // `new` 已返回 Arc<GroupChatService>；其内部 store 经 open(data_dir) 从磁盘加载，
    // 测试先经 GroupStore 落盘镜像数据即可被服务读到。
    // AES-256-GCM 总线加密要求 32 字节密钥（对齐 square 默认 websocket_key 长度）。
    GroupChatService::new(
        dir,
        "http://127.0.0.1:59999",
        "0123456789abcdef0123456789abcdef",
        "ava-test",
        "测试实例",
        tx,
        crate::seat::SeatSlot::new(),
    )
}

#[test]
#[serial]
fn scope_for_session_type_derivation() {
    assert_eq!(
        SessionService::scope_for_session_type("group_chat"),
        RegistryScope::GroupChat
    );
    for t in ["chat", "task", "wechat", "dingtalk", "butler"] {
        assert_eq!(
            SessionService::scope_for_session_type(t),
            RegistryScope::Session
        );
    }
}

#[tokio::test]
async fn restore_scope_and_tools_rebuilds_group_tools() {
    let svc = test_service("restore_hit");
    let gdir = std::env::temp_dir().join(format!("ava_sessions_gc_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&gdir);
    // 先经独立 GroupStore 落盘镜像与绑定，再构造服务（其分区存储按需从磁盘加载索引）。
    {
        let store = crate::group_store::GroupStore::open(&gdir);
        store.upsert(crate::group_store::GroupMirror {
            id: "g-1".into(),
            name: "群".into(),
            owner_id: "me".into(),
            my_role: "owner".into(),
            my_status: "Joined".into(),
            members: vec![],
            created_at: 0,
            unread: 0,
            last_read_id: None,
            policy: "mention_only".into(),
        });
        store.set_session_binding("g-1", "sess-1");
    }
    let gc = test_group_service(&gdir);
    svc.set_group_chat(Arc::downgrade(&gc));
    let partition = ava_harness::transcript::UserPartition::public(&gdir);

    // 命中：GroupChat 作用域 + 重建的 6 个群工具。
    let (scope, tools) = svc
        .restore_scope_and_tools(&partition, "group_chat", "sess-1")
        .await;
    assert_eq!(scope, RegistryScope::GroupChat);
    assert_eq!(tools.len(), 6);

    // 会话未绑定群：保持 GroupChat 作用域，降级为空附加工具。
    let (scope, tools) = svc
        .restore_scope_and_tools(&partition, "group_chat", "sess-none")
        .await;
    assert_eq!(scope, RegistryScope::GroupChat);
    assert!(tools.is_empty());

    // 未 attach 群聊服务（square 未启用）：同样降级。
    let svc2 = test_service("restore_miss");
    let (scope, tools) = svc2
        .restore_scope_and_tools(&partition, "group_chat", "sess-1")
        .await;
    assert_eq!(scope, RegistryScope::GroupChat);
    assert!(tools.is_empty());

    // 非群聊会话：Session 作用域 + 无附加工具。
    let (scope, tools) = svc
        .restore_scope_and_tools(&partition, "chat", "sess-1")
        .await;
    assert_eq!(scope, RegistryScope::Session);
    assert!(tools.is_empty());
    let _ = std::fs::remove_dir_all(&gdir);
}

/// 回归：活跃句柄无实测基线（句柄已激活但未跑完一轮）时，`context_usage`
/// 应回退 transcript 快照而非返回 null——此前活跃分支早退吞掉落盘快照，
/// 打开会话后上下文占用 pill 消失（实测 model_error 后的渠道会话复现）。
#[tokio::test]
async fn context_usage_falls_back_to_transcript_when_handle_has_no_baseline() {
    let svc = test_service("ctx_usage_fallback");
    // 记忆流水线仅满足签名（本用例不触发 run，流水线不会被消费）。
    svc.attach_run_host(test_pipeline(&svc));
    let created = svc
        .create(&public_partition(&svc), None, "chat")
        .await
        .unwrap();
    // 激活句柄但不跑任何回合：meter 无锚点无账面（measure 返回 None）。
    svc.get_or_load_handle(&public_partition(&svc), &created.id)
        .await
        .unwrap();

    // 向 transcript 追加一条带 usage 快照的 result item（模拟历史轮落盘）。
    let path = crate::utils::transcript::find_session_path(&public_partition(&svc), &created.id)
        .unwrap_or_else(|| panic!("session transcript not found: {}", created.id));
    let item = ava_harness::transcript::TranscriptItem {
        item_type: "result".into(),
        uuid: Some("u1".into()),
        parent_uuid: None,
        message: None,
        result: Some("completed".into()),
        subtype: Some("success".into()),
        is_meta: Some(false),
        session_id: Some(created.id.clone()),
        agent_name: None,
        context_usage: Some(ava_harness::transcript::TranscriptContextUsage {
            used_tokens: 45925,
            max_tokens: 200000,
            used_percent: 22,
        }),
        error: None,
        ts_ms: None,
    };
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(f, "{}", serde_json::to_string(&item).unwrap()).unwrap();
    }

    // 有句柄无基线 → 回退 transcript 快照（修复前此处返回 None）。
    let usage = svc
        .context_usage(&public_partition(&svc), &created.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(usage["used_tokens"], 45925);
    assert_eq!(usage["max_tokens"], 200000);
    assert_eq!(usage["used_percent"], 22);
}

/// M3 per-workspace：`build_run_handle` 按会话 workspace 注入记忆工具，两个
/// workspace 的会话各自 SaveMemory 落点互不可见。
#[tokio::test]
async fn session_memory_tools_use_session_workspace() {
    use ava_providers::types::ToolCall;

    let svc_base = test_service_value("mem_tools_ws", Arc::new(NoExperts));
    let data_dir = svc_base.data_dir.clone();
    let memory = crate::memory::MemoryService::new();
    let svc = Arc::new(svc_base.with_memory(memory));

    let ws_a = data_dir.join("ws_a");
    let ws_b = data_dir.join("ws_b");
    std::fs::create_dir_all(&ws_a).unwrap();
    std::fs::create_dir_all(&ws_b).unwrap();

    let noop_update: ava_harness::tool::ToolProgressFn = Arc::new(|_| {});
    let cancel = tokio_util::sync::CancellationToken::new();
    let mut roots = Vec::new();
    for ws in [&ws_a, &ws_b] {
        let store = ava_harness::transcript::SessionStore::new(&data_dir, ws).unwrap();
        let transcript = store.session(false).unwrap();
        let sid = transcript.session_id.clone();
        let handle = handle_assembly::build_run_handle(
            &svc,
            &public_partition(&svc),
            ws,
            &sid,
            "chat",
            transcript,
            RegistryScope::Session,
            vec![],
            /*agent_name*/ None,
            /*agent_prompt*/ None,
            /*todo_store_path*/ None,
            /*approver_override*/ None,
            /*steering_override*/ None,
            /*model_override*/ None,
        )
        .await
        .unwrap();
        // 会话工具面含记忆工具（全局注册已移除，改由装配点按 workspace 注入）。
        let save = handle
            .deps
            .extra_tools
            .iter()
            .find(|t| t.definition().name == "SaveMemory")
            .unwrap_or_else(|| panic!("SaveMemory should be injected for session"));
        assert!(
            handle
                .deps
                .extra_tools
                .iter()
                .any(|t| t.definition().name == "RecallMemory"),
            "RecallMemory should be injected for session"
        );
        // SaveMemory 落点 = 该 workspace 的记忆根。
        let call = ToolCall {
            id: "c1".into(),
            name: "SaveMemory".into(),
            arguments: serde_json::json!({
                "name": "Ws Note", "type": "project",
                "description": "isolation probe", "body": "body"
            }),
        };
        let result = save
            .execute(&call, &cancel, noop_update.clone())
            .await
            .unwrap();
        let text = match &result.content[0] {
            ava_providers::ContentBlock::Text { text } => text.clone(),
            other => panic!("unexpected content block: {other:?}"),
        };
        let written: serde_json::Value = serde_json::from_str(&text).unwrap();
        let path = std::path::PathBuf::from(written["path"].as_str().unwrap());
        let expected_root = ava_harness::memory::MemoryPaths::resolve(&data_dir, ws, None).unwrap();
        assert!(
            path.starts_with(&expected_root.root),
            "落点应在会话 workspace 记忆根下"
        );
        roots.push((expected_root, path));
    }
    // 互不可见：A 库 list 不含 B 写入的文件（反之亦然）。
    let (root_a, path_a) = roots.remove(0);
    let (root_b, path_b) = roots.remove(0);
    assert_ne!(root_a.root, root_b.root);
    assert!(path_a.exists() && path_b.exists());
    assert!(!path_a.starts_with(&root_b.root));
    assert!(!path_b.starts_with(&root_a.root));
}

/// 成员级模型覆盖（ADR-013 D2）：`build_run_handle` 的 `model_override` 非空时
/// 取代默认模型解析（`deps.default_model` 随之切换）；不可用模型给出成员模型
/// 专属错误文案。
#[tokio::test]
async fn build_run_handle_model_override_replaces_default() {
    let svc = test_service("model_override");
    let ws = svc.data_dir.join("ws");
    let store = ava_harness::transcript::SessionStore::new(&svc.data_dir, &ws).unwrap();
    let transcript = store.session(false).unwrap();
    let sid = transcript.session_id.clone();
    let partition = public_partition(&svc);

    // 覆盖为可用模型：生效并写入 deps（工具层/请求基线同源）。
    let handle = handle_assembly::build_run_handle(
        &svc,
        &partition,
        &ws,
        &sid,
        "team_member",
        transcript,
        RegistryScope::Session,
        vec![],
        /*agent_name*/ None,
        /*agent_prompt*/ None,
        /*todo_store_path*/ None,
        /*approver_override*/ None,
        /*steering_override*/ None,
        /*model_override*/ Some("  test:mock  ".into()),
    )
    .await
    .unwrap();
    assert_eq!(handle.deps.default_model, "test:mock");

    // 覆盖为不可用模型：报「成员模型」专属文案（区别于默认模型错误）。
    let transcript2 = store.session(false).unwrap();
    let sid2 = transcript2.session_id.clone();
    let err = handle_assembly::build_run_handle(
        &svc,
        &partition,
        &ws,
        &sid2,
        "team_member",
        transcript2,
        RegistryScope::Session,
        vec![],
        /*agent_name*/ None,
        /*agent_prompt*/ None,
        /*todo_store_path*/ None,
        /*approver_override*/ None,
        /*steering_override*/ None,
        /*model_override*/ Some("ghost:missing".into()),
    )
    .await
    .err()
    .expect("不可用成员模型应报错");
    assert!(
        err.starts_with("成员模型 ghost:missing 不可用"),
        "unexpected error: {err}"
    );

    // 缺省覆盖：沿用默认解析链（空串/None 等价）。
    let transcript3 = store.session(false).unwrap();
    let sid3 = transcript3.session_id.clone();
    let handle3 = handle_assembly::build_run_handle(
        &svc,
        &partition,
        &ws,
        &sid3,
        "team_member",
        transcript3,
        RegistryScope::Session,
        vec![],
        /*agent_name*/ None,
        /*agent_prompt*/ None,
        /*todo_store_path*/ None,
        /*approver_override*/ None,
        /*steering_override*/ None,
        /*model_override*/ None,
    )
    .await
    .unwrap();
    assert_eq!(handle3.deps.default_model, "test:mock");
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// 构造带 role 消息的 transcript item（branch 元数据测试用）。
fn branch_item(
    uuid: &str,
    parent: Option<&str>,
    role: ava_harness::transcript::TranscriptRole,
    is_meta: Option<bool>,
) -> ava_harness::transcript::TranscriptItem {
    ava_harness::transcript::TranscriptItem {
        item_type: "message".into(),
        uuid: Some(uuid.into()),
        parent_uuid: parent.map(Into::into),
        message: Some(ava_harness::transcript::TranscriptMessage {
            role,
            content: Vec::new(),
            source: None,
        }),
        result: None,
        subtype: None,
        is_meta,
        session_id: None,
        agent_name: None,
        context_usage: None,
        error: None,
        ts_ms: None,
    }
}

/// 按给定 items 构建 (by_uuid, children) 血缘索引（与 `messages()` 同构）。
fn branch_maps(
    items: &[ava_harness::transcript::TranscriptItem],
) -> (
    HashMap<&str, &ava_harness::transcript::TranscriptItem>,
    HashMap<&str, Vec<&ava_harness::transcript::TranscriptItem>>,
) {
    let by_uuid: HashMap<&str, &ava_harness::transcript::TranscriptItem> = items
        .iter()
        .filter_map(|it| it.uuid.as_deref().map(|u| (u, it)))
        .collect();
    let mut children: HashMap<&str, Vec<&ava_harness::transcript::TranscriptItem>> = HashMap::new();
    for it in items {
        if let Some(p) = it.parent_uuid.as_deref() {
            children.entry(p).or_default().push(it);
        }
    }
    (by_uuid, children)
}

/// 锚点判定收紧（非 meta user 子节点 ≥ 2）：并行工具结果（多条 tool_result
/// 同挂一条 assistant）不再被误判为 regenerate 分叉版本。
#[test]
#[serial]
fn branch_meta_ignores_parallel_tool_results() {
    use ava_harness::transcript::TranscriptRole;
    let items = vec![
        branch_item("n0", None, TranscriptRole::Notice, None),
        branch_item("a1", Some("n0"), TranscriptRole::Assistant, None),
        branch_item("t1", Some("a1"), TranscriptRole::Assistant, None),
        branch_item("t2", Some("a1"), TranscriptRole::Assistant, None),
        branch_item("t3", Some("a1"), TranscriptRole::Assistant, None),
        branch_item("t4", Some("a1"), TranscriptRole::Assistant, None),
        branch_item("deep", Some("t4"), TranscriptRole::Assistant, None),
    ];
    let (by_uuid, children) = branch_maps(&items);
    for u in ["n0", "a1", "t1", "t2", "t3", "t4", "deep"] {
        let item = by_uuid[u];
        assert_eq!(
            SessionService::branch_meta_of(item, &by_uuid, &children),
            None,
            "并行工具结果不应产生版本元数据: {u}"
        );
    }
}

/// 直线链（无任何 regenerate）：全链无版本元数据。
#[test]
#[serial]
fn branch_meta_linear_chain_has_no_versions() {
    use ava_harness::transcript::TranscriptRole;
    let items = vec![
        branch_item("n0", None, TranscriptRole::Notice, None),
        branch_item("u1", Some("n0"), TranscriptRole::User, None),
        branch_item("a1", Some("u1"), TranscriptRole::Assistant, None),
        branch_item("u2", Some("a1"), TranscriptRole::User, None),
        branch_item("a2", Some("u2"), TranscriptRole::Assistant, None),
    ];
    let (by_uuid, children) = branch_maps(&items);
    for u in ["n0", "u1", "a1", "u2", "a2"] {
        let item = by_uuid[u];
        assert_eq!(
            SessionService::branch_meta_of(item, &by_uuid, &children),
            None
        );
    }
}

/// regenerate 分叉：锚点（用户消息 parent）下出现两条非 meta user，旧链
/// 版本 1、新链版本 2，总数一致。
#[test]
#[serial]
fn branch_meta_marks_regenerate_fork() {
    use ava_harness::transcript::TranscriptRole;
    let items = vec![
        branch_item("n0", None, TranscriptRole::Notice, None),
        branch_item("u1", Some("n0"), TranscriptRole::User, None),
        branch_item("a1", Some("u1"), TranscriptRole::Assistant, None),
        branch_item("u1b", Some("n0"), TranscriptRole::User, None),
        branch_item("a1b", Some("u1b"), TranscriptRole::Assistant, None),
    ];
    let (by_uuid, children) = branch_maps(&items);
    let fork = Some((1, 2, "n0".to_string()));
    for u in ["u1", "a1"] {
        let item = by_uuid[u];
        assert_eq!(
            SessionService::branch_meta_of(item, &by_uuid, &children),
            fork,
            "旧分支应为版本 1: {u}"
        );
    }
    let fork_new = Some((2, 2, "n0".to_string()));
    for u in ["u1b", "a1b"] {
        let item = by_uuid[u];
        assert_eq!(
            SessionService::branch_meta_of(item, &by_uuid, &children),
            fork_new,
            "新分支应为版本 2: {u}"
        );
    }
}

/// 分叉轮之后的新轮次不误标：回走越过本轮 user 命中更高层锚点时，
/// 本轮 user 不在锚点 user 子节点中 → 无版本元数据。
#[test]
#[serial]
fn branch_meta_not_tagged_across_turns() {
    use ava_harness::transcript::TranscriptRole;
    let items = vec![
        branch_item("n0", None, TranscriptRole::Notice, None),
        branch_item("u1", Some("n0"), TranscriptRole::User, None),
        branch_item("a1", Some("u1"), TranscriptRole::Assistant, None),
        branch_item("u1b", Some("n0"), TranscriptRole::User, None),
        branch_item("a1b", Some("u1b"), TranscriptRole::Assistant, None),
        branch_item("u2", Some("a1b"), TranscriptRole::User, None),
        branch_item("a2", Some("u2"), TranscriptRole::Assistant, None),
    ];
    let (by_uuid, children) = branch_maps(&items);
    for u in ["u2", "a2"] {
        let item = by_uuid[u];
        assert_eq!(
            SessionService::branch_meta_of(item, &by_uuid, &children),
            None,
            "分叉轮之后的轮次不应携带版本元数据: {u}"
        );
    }
    // 分叉轮自身仍正确标版本。
    assert_eq!(
        SessionService::branch_meta_of(by_uuid["a1b"], &by_uuid, &children),
        Some((2, 2, "n0".to_string()))
    );
}

/// meta user（钩子/插话注入）不参与锚点计数：仅 1 条非 meta user 时不构成分叉。
#[test]
#[serial]
fn branch_meta_excludes_meta_users_from_fork_count() {
    use ava_harness::transcript::TranscriptRole;
    let items = vec![
        branch_item("n0", None, TranscriptRole::Notice, None),
        branch_item("u1", Some("n0"), TranscriptRole::User, None),
        branch_item("m1", Some("n0"), TranscriptRole::User, Some(true)),
        branch_item("m2", Some("n0"), TranscriptRole::User, Some(true)),
        branch_item("a1", Some("u1"), TranscriptRole::Assistant, None),
    ];
    let (by_uuid, children) = branch_maps(&items);
    for u in ["u1", "m1", "m2", "a1"] {
        let item = by_uuid[u];
        assert_eq!(
            SessionService::branch_meta_of(item, &by_uuid, &children),
            None,
            "meta user 不应触发版本元数据: {u}"
        );
    }
}

// ---- lazy creation（对齐 dsh session-persistence-jsonl unmaterialized 语义） ----

/// 测试用记忆流水线（仅满足 `attach_run_host` 签名，用例不触发 run 不被消费）。
fn test_pipeline(svc: &SessionService) -> Arc<crate::memory_pipeline::MemoryPipeline> {
    let models = Arc::new(crate::providers::ModelStore::load(
        &svc.data_dir,
        Arc::new(std::sync::Mutex::new(
            crate::secrets::SecretStore::new(&svc.data_dir).unwrap(),
        )),
    ));
    Arc::new(crate::memory_pipeline::MemoryPipeline::new(
        Arc::new(std::sync::Mutex::new(ProviderRouter::new())),
        models,
    ))
}

/// lazy creation：交互会话创建零磁盘足迹，进程内立即可见，空态读端点不 404。
#[tokio::test]
async fn create_chat_leaves_no_disk_footprint_until_first_send() {
    let svc = test_service("lazy_footprint");
    svc.attach_run_host(test_pipeline(&svc));
    let created = svc
        .create_chat(&public_partition(&svc), None)
        .await
        .unwrap();

    // 零磁盘足迹：无 JSONL、sessions_meta.json 无记录。
    assert!(
        crate::utils::transcript::find_session_path(&public_partition(&svc), &created.id).is_none(),
        "未发送消息的会话不应有 transcript 文件"
    );
    assert!(!svc
        .load_meta(&public_partition(&svc))
        .contains_key(&created.id));

    // 进程内可见：list/get 正常（对齐 dsh「visible to this process immediately」）。
    assert!(svc
        .list(&public_partition(&svc))
        .await
        .iter()
        .any(|i| i.id == created.id));
    let info = svc.get(&public_partition(&svc), &created.id).await.unwrap();
    assert_eq!(info.id, created.id);
    assert_eq!(info.title, "新会话");

    // 空态读端点不 404（前端新建即打开拉取）。
    assert!(svc
        .messages(&public_partition(&svc), &created.id)
        .unwrap()
        .is_empty());
    let (page, has_more) = svc
        .messages_page(&public_partition(&svc), &created.id, 20, None)
        .unwrap();
    assert!(page.is_empty());
    assert!(!has_more);
    assert!(svc
        .todos(&public_partition(&svc), &created.id)
        .unwrap()
        .is_empty());
    assert_eq!(
        svc.context_usage(&public_partition(&svc), &created.id)
            .await
            .unwrap(),
        None
    );
    // goal API 依赖的 workspace 解析不失效。
    assert!(svc
        .session_workspace(&public_partition(&svc), &created.id)
        .is_some());
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// 列表排序不变式：合并进程内 pending 会话后仍按 updated_at 倒序。
///
/// 回归：pending（新建未落盘）会话若被追加到列表末尾，侧边栏按列表顺序分工作空间
/// 分组，新会话所在分组会被挤到滚动区底部，表现为「新建会话后侧边栏没有刷新」。
#[tokio::test]
async fn list_keeps_updated_at_desc_after_pending_merge() {
    let svc = test_service("list_order_pending");
    svc.attach_run_host(test_pipeline(&svc));
    // 先落盘一条会话，再间隔数毫秒创建未落盘会话，保证两者 updated_at 严格可分。
    let materialized = svc
        .create(&public_partition(&svc), None, "chat")
        .await
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    let pending = svc
        .create_chat(&public_partition(&svc), None)
        .await
        .unwrap();

    let list = svc.list(&public_partition(&svc)).await;
    assert!(
        list.windows(2).all(|w| w[0].updated_at >= w[1].updated_at),
        "合并 pending 后列表必须按 updated_at 倒序: {:?}",
        list.iter()
            .map(|i| (&i.id, &i.updated_at))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        list.first().map(|i| i.id.as_str()),
        Some(pending.id.as_str())
    );
    assert_eq!(
        list.get(1).map(|i| i.id.as_str()),
        Some(materialized.id.as_str())
    );
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// butler 会话：transcript 落保留目录 `projects/_butler/`（不按工作空间指纹
/// 隔离），meta 检索可单例恢复，且对主列表排除（悬浮窗专属视图）。
#[tokio::test]
async fn create_butler_lands_in_reserved_dir_and_excluded_from_list() {
    let svc = test_service("butler_create");
    svc.attach_run_host(test_pipeline(&svc));
    let created = svc
        .create(&public_partition(&svc), None, "butler")
        .await
        .unwrap();

    assert_eq!(created.session_type, "butler");
    assert_eq!(created.workspace_id, "_butler");
    let id = &created.id;
    let transcript = svc
        .data_dir
        .join("projects")
        .join(ava_harness::transcript::BUTLER_PROJECT_DIR)
        .join(format!("{id}.jsonl"));
    assert!(transcript.exists(), "butler transcript 应落保留目录");

    // 单例恢复：meta 按类型检索命中 + 句柄可用（host 命中）。
    assert_eq!(
        svc.find_session_id_by_type(&public_partition(&svc), "butler")
            .as_deref(),
        Some(created.id.as_str())
    );
    svc.get_or_load_handle(&public_partition(&svc), &created.id)
        .await
        .unwrap();

    // 主列表排除；get 单点可见。
    assert!(svc
        .list(&public_partition(&svc))
        .await
        .iter()
        .all(|i| i.id != created.id));
    assert_eq!(
        svc.get(&public_partition(&svc), &created.id)
            .await
            .unwrap()
            .id,
        created.id
    );
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// lazy creation：未落盘会话 rename 仅改进程内登记（随首次发送转正落盘）。
#[tokio::test]
async fn create_chat_pending_rename_updates_registry_only() {
    let svc = test_service("lazy_rename");
    svc.attach_run_host(test_pipeline(&svc));
    let created = svc
        .create_chat(&public_partition(&svc), None)
        .await
        .unwrap();
    let renamed = svc
        .rename(&public_partition(&svc), &created.id, "我的研究")
        .await
        .unwrap();
    assert_eq!(renamed.title, "我的研究");
    assert_eq!(
        svc.get(&public_partition(&svc), &created.id)
            .await
            .unwrap()
            .title,
        "我的研究"
    );
    assert!(
        !svc.load_meta(&public_partition(&svc))
            .contains_key(&created.id),
        "未落盘会话 rename 不应写 sessions_meta.json"
    );
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// 显式标题在首次发送转正后保留：转正落盘的是登记里的显式标题，首条消息
/// 自动命名只接管空标题 / 占位「新会话」，不会覆盖显式标题。
#[tokio::test]
async fn explicit_title_survives_materialization() {
    let svc = test_service("explicit_title");
    svc.attach_run_host(test_pipeline(&svc));
    let created = svc
        .create_chat(&public_partition(&svc), None)
        .await
        .unwrap();
    svc.rename(&public_partition(&svc), &created.id, "重构支付模块")
        .await
        .unwrap();
    svc.materialize_pending_meta(&public_partition(&svc), &created.id);
    let saved = svc.load_meta(&public_partition(&svc));
    let m = saved
        .get(&created.id)
        .unwrap_or_else(|| panic!("转正后 meta 应包含 {}", created.id));
    assert_eq!(m.title, "重构支付模块");
    assert!(!super::autotitle::needs_title(&m.title));
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// lazy creation：未落盘会话删除仅移除进程内登记，无文件残留。
#[tokio::test]
async fn create_chat_pending_delete_removes_registry_entry() {
    let svc = test_service("lazy_delete");
    svc.attach_run_host(test_pipeline(&svc));
    let created = svc
        .create_chat(&public_partition(&svc), None)
        .await
        .unwrap();
    svc.delete(&public_partition(&svc), &created.id)
        .await
        .unwrap();
    assert!(!svc
        .list(&public_partition(&svc))
        .await
        .iter()
        .any(|i| i.id == created.id));
    assert!(svc.get(&public_partition(&svc), &created.id).await.is_err());
    assert!(
        crate::utils::transcript::find_session_path(&public_partition(&svc), &created.id).is_none(),
        "未落盘会话删除后不应有任何 transcript 文件"
    );
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// 归档语义（对齐 dsh `archiveSession`）：只写标记，transcript 保留，
/// 主列表隐藏、归档列表可见；unarchive 原位恢复。
#[tokio::test]
async fn archive_hides_from_list_keeps_transcript_and_unarchive_restores() {
    let svc = test_service("archive_roundtrip");
    svc.attach_run_host(test_pipeline(&svc));
    let created = svc
        .create(&public_partition(&svc), None, "chat")
        .await
        .unwrap();
    let id = &created.id;
    let transcript = crate::utils::transcript::find_session_path(&public_partition(&svc), id)
        .expect("落盘会话应有 transcript");

    // 归档：主列表隐藏、归档列表可见、transcript 原样保留。
    let archived = svc.archive(&public_partition(&svc), id).await.unwrap();
    assert!(archived.archived_at.is_some(), "归档应写入 archived_at");
    assert!(
        svc.list(&public_partition(&svc))
            .await
            .iter()
            .all(|i| &i.id != id),
        "归档后主列表应隐藏"
    );
    assert!(
        svc.list_archived(&public_partition(&svc))
            .await
            .iter()
            .any(|i| &i.id == id),
        "归档后归档列表应可见"
    );
    assert!(transcript.exists(), "归档不得删除 transcript");

    // 幂等：重复归档不改变标记。
    let again = svc.archive(&public_partition(&svc), id).await.unwrap();
    assert_eq!(again.archived_at, archived.archived_at);

    // 恢复：回到主列表，归档列表清空。
    let restored = svc.unarchive(&public_partition(&svc), id).await.unwrap();
    assert!(restored.archived_at.is_none());
    assert!(
        svc.list(&public_partition(&svc))
            .await
            .iter()
            .any(|i| &i.id == id),
        "恢复后应回到主列表"
    );
    assert!(svc
        .list_archived(&public_partition(&svc))
        .await
        .iter()
        .all(|i| &i.id != id));
    assert!(transcript.exists(), "恢复不得触碰 transcript");
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// 未落盘会话（lazy creation）归档：先转正再写标记，避免归档后凭空消失。
#[tokio::test]
async fn archive_pending_session_materializes_then_hides() {
    let svc = test_service("archive_pending");
    svc.attach_run_host(test_pipeline(&svc));
    let created = svc
        .create_chat(&public_partition(&svc), None)
        .await
        .unwrap();
    let id = &created.id;
    assert!(
        !svc.load_meta(&public_partition(&svc)).contains_key(id),
        "前置：未落盘会话无 meta"
    );

    let archived = svc.archive(&public_partition(&svc), id).await.unwrap();
    assert!(archived.archived_at.is_some());
    assert!(
        svc.load_meta(&public_partition(&svc)).contains_key(id),
        "归档应把 pending 转正落盘"
    );
    assert!(
        svc.list(&public_partition(&svc))
            .await
            .iter()
            .all(|i| &i.id != id),
        "归档后主列表应隐藏"
    );
    assert!(
        svc.list_archived(&public_partition(&svc))
            .await
            .iter()
            .any(|i| &i.id == id),
        "归档后归档列表应可见（不得凭空消失）"
    );
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// 物理删除前置：未归档会话拒绝删除（对齐 dsh 两段式，防误删）。
#[tokio::test]
async fn delete_rejects_unarchived_session() {
    let svc = test_service("delete_requires_archive");
    svc.attach_run_host(test_pipeline(&svc));
    let created = svc
        .create(&public_partition(&svc), None, "chat")
        .await
        .unwrap();
    let id = &created.id;
    let transcript = crate::utils::transcript::find_session_path(&public_partition(&svc), id)
        .expect("落盘会话应有 transcript");

    let err = svc.delete(&public_partition(&svc), id).await.unwrap_err();
    assert!(err.contains("未归档"), "未归档会话删除应被拒绝: {err}");
    assert!(transcript.exists(), "拒绝删除时 transcript 必须完好");

    // 归档后才允许彻底删除。
    svc.archive(&public_partition(&svc), id).await.unwrap();
    assert!(svc.delete(&public_partition(&svc), id).await.unwrap());
    assert!(!transcript.exists(), "彻底删除应移除 transcript");
    assert!(svc.get(&public_partition(&svc), id).await.is_err());
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// sessions_meta.json 被写入 BOM / 截断等无法解析时，`save_meta` 必须拒绝
/// 覆盖，保住原文件（历史事故：解析失败 → 空表 → 548KB 索引被写成 1KB）。
///
/// 注意：BOM 不算「不可解析」——剥离后能解析即允许写回（否则 BOM 污染会让
/// 索引永久只读，删除/重命名全部静默失效）。真正损坏（截断）才拒绝。
#[tokio::test]
async fn save_meta_refuses_to_overwrite_unparsable_index() {
    let svc = test_service("meta_corrupt_guard");
    let path = svc.data_dir.join("sessions_meta.json");
    // 截断的 JSON：剥离 BOM 也无法解析，属真正损坏。
    let bytes = br#"{"s1":{"title":"t","workspace_id":"w","#.to_vec();
    std::fs::write(&path, &bytes).unwrap();

    svc.save_meta(&public_partition(&svc), &HashMap::new());
    assert_eq!(
        std::fs::read(&path).unwrap(),
        bytes,
        "解析失败时不得覆盖原文件"
    );
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// BOM 污染不算损坏：剥离后能解析即允许写回（否则索引永久只读）。
#[tokio::test]
async fn save_meta_accepts_bom_prefixed_index() {
    let svc = test_service("meta_bom_writable");
    let path = svc.data_dir.join("sessions_meta.json");
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(br#"{"s1":{"title":"t","workspace_id":"w","workspace_path":"p","session_type":"chat","updated_at":"x"}}"#);
    std::fs::write(&path, &bytes).unwrap();

    // 写回应成功（BOM 剥离后可解析），且新文件不带 BOM。
    svc.save_meta(&public_partition(&svc), &HashMap::new());
    let after = std::fs::read(&path).unwrap();
    assert_ne!(after, bytes, "BOM 文件应被正常覆盖");
    assert!(
        !after.starts_with(&[0xEF, 0xBB, 0xBF]),
        "写回的文件不应带 BOM"
    );
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// BOM 污染：剥离后无损解析，标题不丢（历史事故的常见形态）。
#[tokio::test]
async fn load_meta_strips_bom_without_losing_titles() {
    let svc = test_service("meta_bom");
    svc.attach_run_host(test_pipeline(&svc));
    let created = svc
        .create(&public_partition(&svc), None, "chat")
        .await
        .unwrap();
    let id = &created.id;
    svc.rename(&public_partition(&svc), id, "保留的标题")
        .await
        .unwrap();

    // 注入 BOM（模拟 Set-Content -Encoding UTF8 的污染）。
    let path = svc.data_dir.join("sessions_meta.json");
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(&std::fs::read(&path).unwrap());
    std::fs::write(&path, &bytes).unwrap();

    // 剥离 BOM 后解析成功：标题完整保留，不走重建。
    let loaded = svc.load_meta(&public_partition(&svc));
    assert_eq!(loaded[id].title, "保留的标题", "BOM 不应导致标题丢失");
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// meta 是纯派生缓存：真正损坏（截断）时从 transcript 重建，会话不丢（只丢标题）。
#[tokio::test]
async fn load_meta_rebuilds_from_transcripts_when_corrupted() {
    let svc = test_service("meta_rebuild");
    svc.attach_run_host(test_pipeline(&svc));
    let created = svc
        .create(&public_partition(&svc), None, "chat")
        .await
        .unwrap();
    let id = &created.id;
    assert!(
        svc.load_meta(&public_partition(&svc)).contains_key(id),
        "前置：会话已落盘 meta"
    );

    // 截断文件：剥离 BOM 也无法解析，属真正损坏。
    let path = svc.data_dir.join("sessions_meta.json");
    std::fs::write(&path, br#"{"s1":{"title":"t","#).unwrap();

    // 重建：会话仍在（标题降级为「新会话」），不因索引损坏而消失。
    let rebuilt = svc.load_meta(&public_partition(&svc));
    assert!(
        rebuilt.contains_key(id),
        "索引损坏后应从 transcript 重建出该会话"
    );
    assert_eq!(
        rebuilt[id].title, "新会话",
        "标题无法从 transcript 反推，降级"
    );
    assert!(
        svc.list(&public_partition(&svc))
            .await
            .iter()
            .any(|i| &i.id == id),
        "重建后会话应出现在主列表"
    );
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// 索引**缺失**（非损坏）时重建结果应回写落盘：启动期只需重建一次，
/// 后续 load_meta 直接读缓存，不再重复全量扫描 transcript（历史噪声：
/// 63 个会话 → 每次调用各发一条重建日志）。空重建（无 transcript）不物化文件。
#[tokio::test]
async fn load_meta_persists_rebuilt_index_when_missing() {
    let svc = test_service("meta_rebuild_persist");
    svc.attach_run_host(test_pipeline(&svc));
    let path = svc.data_dir.join("sessions_meta.json");

    // 前置：无 transcript → 空重建，不物化缓存文件。
    assert!(!path.exists(), "前置：索引缺失");
    assert!(svc.load_meta(&public_partition(&svc)).is_empty());
    assert!(!path.exists(), "空重建不应物化空索引文件");

    // 建 transcript 后删除索引 → 重建并回写。
    let created = svc
        .create(&public_partition(&svc), None, "chat")
        .await
        .unwrap();
    std::fs::remove_file(&path).unwrap();

    let rebuilt = svc.load_meta(&public_partition(&svc));
    assert!(
        rebuilt.contains_key(&created.id),
        "索引缺失后应从 transcript 重建"
    );
    assert!(path.exists(), "重建结果应回写派生缓存，保证只重建一次");

    // 二次读取走缓存（若回写丢失，损坏分支测试 load_meta_rebuilds_from_transcripts
    // 已覆盖重建正确性；此处断言文件可解析且内容一致即可）。
    let reparsed = svc.load_meta(&public_partition(&svc));
    assert_eq!(reparsed, rebuilt, "回写后的缓存应与重建结果一致");
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// 索引完好但缺单条目（历史损坏恢复遗漏/转正漏写）：heal_missing_meta 从
/// transcript 合成条目并回写缓存，会话可续聊；无 transcript 的 id 维持
/// 「未知会话」语义。
#[tokio::test]
async fn heal_missing_meta_restores_orphaned_transcript() {
    let svc = test_service("meta_heal_missing_entry");
    svc.attach_run_host(test_pipeline(&svc));
    let created = svc
        .create(&public_partition(&svc), None, "chat")
        .await
        .unwrap();
    let id = created.id;

    // 模拟索引缺单条目：整表读出后仅删除该条目并写回（文件本身完好，
    // 不触发 load_meta 的损坏重建分支）。
    let mut all = svc.load_meta(&public_partition(&svc));
    all.remove(&id);
    svc.save_meta(&public_partition(&svc), &all);
    assert!(
        !svc.load_meta(&public_partition(&svc)).contains_key(&id),
        "前置：该会话条目已缺失且索引可解析"
    );

    let healed = svc
        .heal_missing_meta(&public_partition(&svc), &id)
        .expect("transcript 在盘应合成条目");
    assert_eq!(healed.title, "新会话", "标题无法从 transcript 反推，降级");
    assert_eq!(healed.session_type, "chat");
    // 回写落盘：后续 load_meta 直接命中，无需再次扫描。
    assert!(
        svc.load_meta(&public_partition(&svc)).contains_key(&id),
        "合成条目应回写派生缓存"
    );
    // 无 transcript 的 id（含未转正 lazy 会话）维持未知语义。
    assert!(svc.heal_missing_meta(&public_partition(&svc), "0xdead-00000001").is_none());
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// 重建时 workspace_path 从注册表反查真实路径：编码目录名不可逆（路径内 `-`
/// 与分隔符折叠同字符），注册表 id=project_dir_for(path) 是精确映射；未注册
/// 目录降级为目录名（历史事故形态：侧栏分组显示编码指纹名）。
#[tokio::test]
#[serial]
async fn rebuild_resolves_workspace_path_from_registry() {
    let svc = test_service("meta_rebuild_registry");
    svc.attach_run_host(test_pipeline(&svc));
    let created = svc
        .create(&public_partition(&svc), None, "chat")
        .await
        .unwrap();
    let id = created.id;

    // 注册表：登记缺省工作空间（分区派生）的真实路径（与 workspaces.rs register 同源派生）。
    let ws_root = default_workspace_for(&public_partition(&svc));
    std::fs::create_dir_all(&ws_root).unwrap();
    let ws_root = ws_root.canonicalize().unwrap();
    let ws_id = ava_harness::transcript::project_dir_for(&ws_root);
    let conn = rusqlite::Connection::open(svc.data_dir.join("user.db")).unwrap();
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS workspaces (
            id TEXT PRIMARY KEY, path TEXT UNIQUE NOT NULL, name TEXT NOT NULL,
            created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO workspaces (id, path, name) VALUES (?1, ?2, ?3)",
        rusqlite::params![ws_id, ws_root.to_string_lossy(), "ws"],
    )
    .unwrap();
    drop(conn);

    // 未注册编码目录：手造 transcript 文件（重建只需文件名与 mtime）。
    let fake_dir = public_partition(&svc)
        .projects()
        .join("--C-workspace-Fake--");
    std::fs::create_dir_all(&fake_dir).unwrap();
    std::fs::write(fake_dir.join("0xfake-00000000.jsonl"), "").unwrap();

    // 截断 meta 触发重建。
    std::fs::write(
        svc.data_dir.join("sessions_meta.json"),
        br#"{"s1":{"title":"t","#,
    )
    .unwrap();
    let rebuilt = svc.load_meta(&public_partition(&svc));

    assert_eq!(
        rebuilt[&id].workspace_id, ws_id,
        "前置：会话应落默认工作空间目录"
    );
    assert_eq!(
        rebuilt[&id].workspace_path,
        ws_root.to_string_lossy(),
        "注册表命中应反查真实路径"
    );
    assert_eq!(
        rebuilt["0xfake-00000000"].workspace_path, "--C-workspace-Fake--",
        "未注册目录降级保持目录名"
    );
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// 系统内部清理（编排节点回收）走 `delete_internal`：绕过用户两段式删除的
/// 「须先归档」校验，且 `list_all` 能命中归档会话（`list` 不含归档）。
#[tokio::test]
async fn internal_delete_bypasses_archive_gate() {
    let svc = test_service("workspace_cascade_archived");
    svc.attach_run_host(test_pipeline(&svc));
    let created = svc
        .create(&public_partition(&svc), None, "chat")
        .await
        .unwrap();
    let id = &created.id;
    let transcript = crate::utils::transcript::find_session_path(&public_partition(&svc), id)
        .expect("落盘会话应有 transcript");
    svc.archive(&public_partition(&svc), id).await.unwrap();
    assert!(
        svc.list(&public_partition(&svc))
            .await
            .iter()
            .all(|i| &i.id != id),
        "归档后不在主列表"
    );

    // 全量清单含归档；按 workspace_id 命中并可内部删除（不经归档校验）。
    assert!(svc
        .list_all(&public_partition(&svc))
        .await
        .iter()
        .any(|i| &i.id == id));
    assert!(svc
        .delete_internal(&public_partition(&svc), id)
        .await
        .unwrap());
    assert!(!transcript.exists(), "内部删除应移走 transcript");
    // 移入回收站而非抹盘：误删有兜底窗口。
    let trashed = std::fs::read_dir(svc.data_dir.join("trash"))
        .map(|d| d.filter_map(Result::ok).count())
        .unwrap_or(0);
    assert_eq!(trashed, 1, "transcript 应移入回收站");
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// 工作空间移除只归档其下会话，不物理删除 transcript（误操作可经历史归档找回）。
#[tokio::test]
async fn workspace_removal_archives_sessions_instead_of_deleting() {
    let svc = test_service("workspace_removal_archives");
    svc.attach_run_host(test_pipeline(&svc));
    let created = svc
        .create(&public_partition(&svc), None, "chat")
        .await
        .unwrap();
    let id = &created.id;
    let transcript = crate::utils::transcript::find_session_path(&public_partition(&svc), id)
        .expect("落盘会话应有 transcript");
    let ws_id = svc.load_meta(&public_partition(&svc))[id]
        .workspace_id
        .clone();

    // 复刻 remove_workspace 的会话处理：按 workspace_id 归档（跳过已归档）。
    for s in svc.list_all(&public_partition(&svc)).await {
        if s.workspace_id == ws_id && s.archived_at.is_none() {
            svc.archive(&public_partition(&svc), &s.id).await.unwrap();
        }
    }

    assert!(transcript.exists(), "归档不得删除 transcript");
    assert!(
        svc.list(&public_partition(&svc))
            .await
            .iter()
            .all(|i| &i.id != id),
        "归档后不在主列表"
    );
    assert!(
        svc.list_archived(&public_partition(&svc))
            .await
            .iter()
            .any(|i| &i.id == id),
        "应出现在归档列表"
    );
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// 转正：pending 元信息移入 sessions_meta.json，登记表清空；幂等（非 pending 为 no-op）。
#[tokio::test]
async fn pending_meta_materializes_into_sessions_meta() {
    let svc = test_service("lazy_materialize");
    svc.attach_run_host(test_pipeline(&svc));
    let created = svc
        .create_chat(&public_partition(&svc), None)
        .await
        .unwrap();
    svc.materialize_pending_meta(&public_partition(&svc), &created.id);
    let saved = svc.load_meta(&public_partition(&svc));
    let m = saved
        .get(&created.id)
        .unwrap_or_else(|| panic!("转正后 meta 应包含 {}", created.id));
    assert_eq!(m.title, "新会话");
    assert_eq!(m.session_type, "chat");
    assert!(
        svc.take_pending_meta(&public_partition(&svc), &created.id)
            .is_none(),
        "转正后登记应清空"
    );
    // 幂等：已转正会话再次调用为 no-op（不 panic、meta 不回退）。
    svc.materialize_pending_meta(&public_partition(&svc), &created.id);
    assert!(svc
        .load_meta(&public_partition(&svc))
        .contains_key(&created.id));
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// 转正后（meta 已落盘）到首条 transcript append（jsonl 创建）之间的可见性
/// 窗口内 list() 仍必须包含该会话：meta-only 会话合并进列表，消灭「发送后
/// 列表刷新恰好落入窗口 → 侧边栏丢失活跃会话」的缺口。
#[tokio::test]
async fn list_includes_meta_only_sessions_without_jsonl() {
    let svc = test_service("meta_only_list");
    svc.attach_run_host(test_pipeline(&svc));
    let created = svc
        .create_chat(&public_partition(&svc), None)
        .await
        .unwrap();
    svc.materialize_pending_meta(&public_partition(&svc), &created.id);
    // 窗口态：pending 已清空、jsonl 未创建。
    assert!(
        svc.take_pending_meta(&public_partition(&svc), &created.id)
            .is_none(),
        "转正后登记应清空"
    );
    assert!(
        crate::utils::transcript::find_session_path(&public_partition(&svc), &created.id).is_none(),
        "前置条件：窗口态下 jsonl 尚未创建"
    );
    let hit = svc
        .list(&public_partition(&svc))
        .await
        .into_iter()
        .find(|i| i.id == created.id)
        .unwrap_or_else(|| panic!("meta-only 会话应在 list() 中可见: {}", created.id));
    assert_eq!(hit.title, "新会话");
    assert_eq!(hit.session_type, "chat");
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// lazy creation：未落盘会话的智能体绑定写入进程内登记（转正随 meta 落盘）。
#[tokio::test]
async fn set_agent_on_pending_session_updates_pending_entry() {
    let svc = Arc::new(test_service_value("lazy_set_agent", Arc::new(OneExpert)));
    svc.attach_run_host(test_pipeline(&svc));
    let created = svc
        .create_chat(&public_partition(&svc), None)
        .await
        .unwrap();
    svc.set_agent(&public_partition(&svc), &created.id, Some("expert-1"))
        .await
        .unwrap();
    assert!(
        !svc.load_meta(&public_partition(&svc))
            .contains_key(&created.id),
        "未落盘会话 set_agent 不应写 sessions_meta.json"
    );
    let pending = svc
        .take_pending_meta(&public_partition(&svc), &created.id)
        .unwrap();
    assert_eq!(pending.agent_type.as_deref(), Some("expert-1"));
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// 默认模型读取链（P2-a-2）：会话内选择 > 策略表 conversation > 装配期兜底。
#[tokio::test]
async fn default_model_read_chain_selection_then_policy_then_fallback() {
    use crate::providers::{entry_from_input, ModelRecord, ModelStore};
    // 策略存储：models 表 local:m1（enabled）+ conversation 策略指向它。
    let dir = std::env::temp_dir().join(format!("ava_sessions_chain_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let secrets = Arc::new(std::sync::Mutex::new(
        crate::secrets::SecretStore::new(&dir).unwrap(),
    ));
    let store = Arc::new(ModelStore::load(&dir, secrets));
    let p = ava_harness::transcript::UserPartition::public(&dir);
    let rec = ModelRecord {
        id: "local:m1".into(),
        provider_name: "local".into(),
        model_id: "m1".into(),
        display_name: String::new(),
        base_url: Some("http://127.0.0.1:59999".into()),
        protocol: None,
        kind: "chat".into(),
        entry: entry_from_input("local", "m1".to_string(), None, None),
        source: "manual".into(),
        enabled: true,
        last_test_ok: None,
        last_test_at: None,
    };
    store.insert(&p, rec.clone(), None).unwrap();
    store.policy_set(&p, "conversation", "local:m1").unwrap();

    // 未装配策略存储：策略级跳过，直接回退装配期兜底。
    let plain = test_service_value("chain_plain", Arc::new(NoExperts));
    assert_eq!(
        plain.resolve_default_model(&public_partition(&plain), None),
        "test:mock"
    );
    assert_eq!(
        plain.resolve_default_model(&public_partition(&plain), Some("no-such-session")),
        "test:mock"
    );

    // 装配策略存储：策略级生效（级别 3 优先于兜底）。
    let svc = Arc::new(
        test_service_value("chain", Arc::new(NoExperts)).with_model_store(Arc::clone(&store)),
    );
    // 路由表同步注册 local:m1（create_chat 装配期需可解析策略模型）。
    svc.router
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .register_route_model(rec, Arc::new(MockProvider));
    assert_eq!(
        svc.resolve_default_model(&public_partition(&svc), None),
        "local:m1"
    );
    svc.attach_run_host(test_pipeline(&svc));

    // 会话内选择（级别 2，pending 会话登记）覆盖策略级。
    let created = svc
        .create_chat(&public_partition(&svc), None)
        .await
        .unwrap();
    svc.set_model_selection(&public_partition(&svc), &created.id, Some("test:mock"))
        .unwrap();
    assert_eq!(
        svc.resolve_default_model(&public_partition(&svc), Some(&created.id)),
        "test:mock"
    );
    // 清除选择 → 回落策略级。
    svc.set_model_selection(&public_partition(&svc), &created.id, None)
        .unwrap();
    assert_eq!(
        svc.resolve_default_model(&public_partition(&svc), Some(&created.id)),
        "local:m1"
    );
    // 策略未设置 → 级别 3.5 回退本分区首个启用的对话模型：账号已配置模型但
    // 未指定对话默认时仍可建会话（不再落到装配期兜底并报找不到 Provider）。
    store.policy_set(&p, "conversation", "").unwrap();
    assert_eq!(
        svc.resolve_default_model(&public_partition(&svc), None),
        "local:m1"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 标题模型解析（P2-b-1）：autotitle 场景 > conversation 场景 > 装配期兜底。
#[test]
#[serial]
fn resolve_title_model_policy_precedence() {
    use crate::providers::ModelStore;
    let dir = std::env::temp_dir().join(format!("ava_sessions_title_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let secrets = Arc::new(std::sync::Mutex::new(
        crate::secrets::SecretStore::new(&dir).unwrap(),
    ));
    let store = Arc::new(ModelStore::load(&dir, secrets));
    let p = ava_harness::transcript::UserPartition::public(&dir);

    // 未装配策略存储 → 装配期兜底。
    let plain = test_service_value("title_plain", Arc::new(NoExperts));
    assert_eq!(
        super::autotitle::resolve_title_model(&plain, &p),
        "test:mock"
    );

    // 装配存储但无策略行 → 兜底。
    let svc = Arc::new(
        test_service_value("title_none", Arc::new(NoExperts)).with_model_store(Arc::clone(&store)),
    );
    assert_eq!(super::autotitle::resolve_title_model(&svc, &p), "test:mock");

    // 仅 conversation → 回退 conversation。
    store.policy_set(&p, "conversation", "local:conv").unwrap();
    assert_eq!(super::autotitle::resolve_title_model(&svc, &p), "local:conv");

    // autotitle 优先。
    store.policy_set(&p, "autotitle", "local:title").unwrap();
    assert_eq!(super::autotitle::resolve_title_model(&svc, &p), "local:title");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 轮边界链接竞态（user 与 assistant 首条同父）不构成分叉：user 子节点数 = 1。
#[test]
#[serial]
fn branch_meta_ignores_turn_boundary_race() {
    use ava_harness::transcript::TranscriptRole;
    let items = vec![
        branch_item("prev", None, TranscriptRole::Assistant, None),
        branch_item("u2", Some("prev"), TranscriptRole::User, None),
        branch_item("a2", Some("prev"), TranscriptRole::Assistant, None),
    ];
    let (by_uuid, children) = branch_maps(&items);
    for u in ["prev", "u2", "a2"] {
        let item = by_uuid[u];
        assert_eq!(
            SessionService::branch_meta_of(item, &by_uuid, &children),
            None,
            "轮边界竞态不应产生版本元数据: {u}"
        );
    }
}

/// 恢复投影：model_error result item → error notice（Error assistant 不落盘，
/// result 是恢复数据中唯一错误来源；不投影则刷新后错误轮只剩 user 消息空 turn）。
/// interrupted → 「任务已手动终止」标记 notice（Aborted assistant 同样不落盘）。
/// 其余终态（completed / max_turns_exceeded）不投影。
#[test]
#[serial]
fn result_item_projects_error_notice_on_recovery() {
    let item = |result: &str| ava_harness::transcript::TranscriptItem {
        item_type: "result".into(),
        uuid: Some("r1".into()),
        parent_uuid: None,
        message: None,
        result: Some(result.into()),
        subtype: Some("error".into()),
        is_meta: Some(false),
        session_id: Some("s1".into()),
        agent_name: None,
        context_usage: None,
        error: None,
        ts_ms: None,
    };
    let empty: HashMap<&str, &ava_harness::transcript::TranscriptItem> = HashMap::new();

    let dto = super::messages::item_to_message(&item("model_error"), "s1", Path::new(""), &empty)
        .expect("model_error result 应投影为 error notice");
    assert_eq!(dto.id, "r1");
    assert_eq!(dto.role, "notice");
    let notice = dto.notice.expect("notice 字段应存在");
    assert_eq!(notice.kind, "error");
    assert!(!notice.text.is_empty());

    let dto = super::messages::item_to_message(&item("interrupted"), "s1", Path::new(""), &empty)
        .expect("interrupted result 应投影为终止标记 notice");
    assert_eq!(dto.id, "r1");
    assert_eq!(dto.role, "notice");
    let notice = dto.notice.expect("notice 字段应存在");
    assert_eq!(notice.kind, "interrupted");
    assert_eq!(notice.text, "任务已手动终止");

    for status in ["completed", "max_turns_exceeded"] {
        assert!(
            super::messages::item_to_message(&item(status), "s1", Path::new(""), &empty).is_none(),
            "{status} 终态不应投影"
        );
    }
}

/// retry 守卫（对齐 dsh manual continuation）：仅「末轮以 model_error 收尾」可重试。
/// 已完成回合拒绝；错误轮通过守卫后回拨叶子指针到用户锚点，空输入续跑
/// （无新增 user item），新内容血缘链连续回到用户锚点。
#[tokio::test]
async fn retry_requires_retriable_error_tail_with_user_anchor() {
    // 场景 A：正常完成回合（result=completed）→ 拒绝。
    let svc = test_service("retry_guard");
    svc.attach_run_host(test_pipeline(&svc));
    let done = svc
        .create_chat(&public_partition(&svc), None)
        .await
        .unwrap();
    let handle = svc
        .get_or_load_handle(&public_partition(&svc), &done.id)
        .await
        .unwrap();
    {
        let mut session = handle
            .transcript
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        session.append_user("u1", "你好").unwrap();
        session.append_assistant("a1", "回答", "", &[]).unwrap();
        session.append_result("r1", "completed").unwrap();
    }
    let err = svc
        .retry(
            &public_partition(&svc),
            &done.id, /*model*/ None, /*reasoning_effort*/ None,
        )
        .await
        .unwrap_err();
    assert!(err.contains("仅可重试错误回合"), "{err}");
    let _ = std::fs::remove_dir_all(&svc.data_dir);

    // 场景 B：model_error 收尾（run 收尾权威落盘形态）→ 通过守卫，启动空输入
    // 续跑 run（MockProvider 空流立即收尾）。
    let svc2 = test_service("retry_guard_ok");
    svc2.attach_run_host(test_pipeline(&svc2));
    let broken = svc2
        .create_chat(&public_partition(&svc2), None)
        .await
        .unwrap();
    let handle2 = svc2
        .get_or_load_handle(&public_partition(&svc2), &broken.id)
        .await
        .unwrap();
    let user_uuid = {
        let mut session = handle2
            .transcript
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let u = session.append_user("u1", "你好").unwrap();
        session.append_result("r1", "model_error").unwrap();
        u
    };
    svc2.retry(
        &public_partition(&svc2),
        &broken.id, /*model*/ None, /*reasoning_effort*/ None,
    )
    .await
    .unwrap();

    // 轮询等待 retry run 收尾（新 result item 追加）。单线程 tokio runtime
    // 下必须 await 让出执行权，spawn 的 run 任务才能被调度。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let items = loop {
        let items = handle2
            .transcript
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .items
            .clone();
        if items.len() > 2 || std::time::Instant::now() > deadline {
            break items;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert!(
        items.len() > 2,
        "retry run 未收尾（items: {}）",
        items.len()
    );
    // Retry 空输入续跑：不追加任何 user item（不回放原文、不新建提问）。
    assert!(
        items.iter().skip(2).all(|i| i.item_type != "user"),
        "retry 不应产生新的用户消息"
    );
    // 血缘链连续：从末条沿 parent 回溯到达用户锚点（rewind 生效，新内容
    // 挂在 user 下而非旧错误 result 下）。
    let by_uuid: std::collections::HashMap<&str, &ava_harness::transcript::TranscriptItem> = items
        .iter()
        .filter_map(|i| i.uuid.as_deref().map(|u| (u, i)))
        .collect();
    let mut cursor = items.last().unwrap().clone();
    while let Some(parent) = cursor.parent_uuid.clone() {
        cursor = by_uuid.get(parent.as_str()).copied().unwrap().clone();
    }
    assert_eq!(cursor.uuid.as_deref(), Some(user_uuid.as_str()));
    let _ = std::fs::remove_dir_all(&svc2.data_dir);

    // 场景 C：尾部 model_error 但会话内无用户消息（回拨锚点缺失）→ 拒绝。
    let svc3 = test_service("retry_guard_noanchor");
    svc3.attach_run_host(test_pipeline(&svc3));
    let empty = svc3
        .create_chat(&public_partition(&svc3), None)
        .await
        .unwrap();
    let handle3 = svc3
        .get_or_load_handle(&public_partition(&svc3), &empty.id)
        .await
        .unwrap();
    handle3
        .transcript
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .append_result("r1", "model_error")
        .unwrap();
    let err = svc3
        .retry(
            &public_partition(&svc3),
            &empty.id, /*model*/ None, /*reasoning_effort*/ None,
        )
        .await
        .unwrap_err();
    assert!(err.contains("未找到用户消息"), "{err}");
    let _ = std::fs::remove_dir_all(&svc3.data_dir);
}

/// projection_baseline 冷读分支的 Phase 4 落盘缓存接线：run_host 未装配时，
/// 首次调用全量重放并回写 state.json；二次调用命中缓存直接返回（快照整体
/// 相等）；transcript 追加后水位不符自动丢弃缓存走重放 + 回写新水位。
#[test]
#[serial]
fn projection_baseline_cold_read_writes_then_hits_disk_cache() {
    let svc = test_service("projection_baseline_cache");
    let id = "cache-probe-1";
    let proj_dir = svc.data_dir.join("projects").join("probe");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let transcript = proj_dir.join(format!("{id}.jsonl"));
    let item = |uuid: &str| ava_harness::transcript::TranscriptItem {
        item_type: "message".to_string(),
        uuid: Some(uuid.to_string()),
        parent_uuid: None,
        message: Some(ava_harness::transcript::TranscriptMessage {
            role: ava_harness::transcript::TranscriptRole::User,
            content: vec![ava_harness::transcript::TranscriptBlock::Text {
                text: "hello".to_string(),
            }],
            source: None,
        }),
        result: None,
        subtype: None,
        is_meta: None,
        session_id: None,
        agent_name: None,
        context_usage: None,
        error: None,
        ts_ms: None,
    };
    let write = |items: &[ava_harness::transcript::TranscriptItem], path: &Path| {
        let body = items
            .iter()
            .map(|it| serde_json::to_string(it).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(path, body + "\n").unwrap();
    };
    write(&[item("u1"), item("u2")], &transcript);

    // 首次冷读：全量重放 + 回写缓存（state.json 生成，水位 = 非空行数）。
    let first = svc
        .projection_baseline(&public_partition(&svc), id)
        .unwrap()
        .unwrap();
    assert_eq!(first.as_of_seq, 2);
    let state = proj_dir
        .join("projection-cache")
        .join(id)
        .join("state.json");
    assert!(state.exists(), "首次冷读应回写 state.json");

    // 二次调用命中缓存：快照整体相等（与首次重放同值同水位）。
    let second = svc
        .projection_baseline(&public_partition(&svc), id)
        .unwrap()
        .unwrap();
    assert_eq!(second, first, "缓存命中应返回与首次重放一致的快照");

    // transcript 追加 → 水位不符 → 丢弃缓存重放 + 回写新水位。
    write(&[item("u1"), item("u2"), item("u3")], &transcript);
    let third = svc
        .projection_baseline(&public_partition(&svc), id)
        .unwrap()
        .unwrap();
    assert_eq!(third.as_of_seq, 3);
    let raw: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap();
    assert_eq!(raw["as_of_seq"], 3, "回写缓存应更新水位");
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// 唤醒预算（方案 §6）：缺省不封顶（对齐 dsh unset 默认，连续多次 Woke 不耗尽）；
/// 跨会话隔离；用户输入拉起 run 的 reset 清零恢复。
#[test]
#[serial]
fn wake_budget_unbounded_by_default_and_isolates_sessions() {
    let svc = test_service("wake_budget");
    let a = "sess-wake-a";
    let b = "sess-wake-b";
    assert!(!svc.wake_budget_exhausted(a));
    for _ in 0..5 {
        svc.record_wake(a);
        assert!(
            !svc.wake_budget_exhausted(a),
            "缺省不封顶：连续 Woke 不耗尽"
        );
    }
    // 跨会话隔离：b 的预算不受 a 计数影响。
    assert!(!svc.wake_budget_exhausted(b));
    // 用户输入拉起 run（RunSource::User → reset）清零恢复。
    svc.reset_wake_budget(a);
    assert!(!svc.wake_budget_exhausted(a));
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// 装配期注入的预算上限生效（with_wake_budget，service 级 opt-in 配置）。
#[test]
#[serial]
fn wake_budget_respects_configured_max() {
    let svc =
        Arc::new(test_service_value("wake_budget_max", Arc::new(NoExperts)).with_wake_budget(1));
    svc.record_wake("sess-max");
    assert!(
        svc.wake_budget_exhausted("sess-max"),
        "上限 1：首次 Woke 即耗尽"
    );
    svc.reset_wake_budget("sess-max");
    assert!(!svc.wake_budget_exhausted("sess-max"));
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// 句柄清理连带删预算（drop_run_handle 开头 reset，方案 §6；无 run_host 装配
/// 时安全 no-op 但 reset 仍生效）。
#[test]
#[serial]
fn wake_budget_reset_on_handle_drop() {
    let svc =
        Arc::new(test_service_value("wake_budget_drop", Arc::new(NoExperts)).with_wake_budget(1));
    let id = "sess-drop";
    svc.record_wake(id);
    assert!(svc.wake_budget_exhausted(id));
    svc.drop_run_handle(id);
    assert!(!svc.wake_budget_exhausted(id), "句柄清理应连带清零预算");
    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// B2-c 分区隔离断言：public 分区与 user-b 分区各自创建会话后，跨分区的
/// list / get / messages / todos 互不可见（owner 过滤 + 目录即边界），archive /
/// delete / rename 跨分区一律「未知会话」拒绝；list_all / list_archived 各自
/// 仅见自己条目，分区内归档链路正常。
#[tokio::test]
#[serial]
async fn partition_isolates_session_views_across_users() {
    let svc = test_service("partition_isolation");
    svc.attach_run_host(test_pipeline(&svc));
    let public = public_partition(&svc);
    let user_b = ava_harness::transcript::UserPartition::for_user(&svc.data_dir, "user-b").unwrap();

    // 各分区创建会话（owner 随分区 uid 落盘；lazy 创建不依赖 run_host，
    // 程序化 create 的分区语义在创建链测试已覆盖）。
    let in_public = svc.create_chat(&public, None).await.unwrap();
    let in_user_b = svc.create_chat(&user_b, None).await.unwrap();

    // 主列表：各自只见自己条目。
    let public_list = svc.list(&public).await;
    assert!(
        public_list.iter().any(|i| i.id == in_public.id),
        "public 列表应见自己的会话"
    );
    assert!(
        public_list.iter().all(|i| i.id != in_user_b.id),
        "public 列表不应见 user-b 的会话"
    );
    let user_b_list = svc.list(&user_b).await;
    assert!(
        user_b_list.iter().any(|i| i.id == in_user_b.id),
        "user-b 列表应见自己的会话"
    );
    assert!(
        user_b_list.iter().all(|i| i.id != in_public.id),
        "user-b 列表不应见 public 的会话"
    );
    // 全量列表（含归档）同样按分区隔离。
    let public_all = svc.list_all(&public).await;
    assert!(public_all.iter().any(|i| i.id == in_public.id));
    assert!(public_all.iter().all(|i| i.id != in_user_b.id));

    // 跨分区读取：get / messages / todos 一律「未知会话」。
    let err = svc.get(&public, &in_user_b.id).await.unwrap_err();
    assert!(err.contains("未知会话"), "{err}");
    let err = svc.messages(&user_b, &in_public.id).unwrap_err();
    assert!(err.contains("未知会话"), "{err}");
    let err = svc.todos(&user_b, &in_public.id).unwrap_err();
    assert!(err.contains("未知会话"), "{err}");

    // 跨分区写操作：archive / delete / rename 一律拒绝。
    for err in [
        svc.archive(&public, &in_user_b.id).await.unwrap_err(),
        svc.delete(&public, &in_user_b.id).await.unwrap_err(),
        svc.rename(&user_b, &in_public.id, "越权改名")
            .await
            .unwrap_err(),
    ] {
        assert!(err.contains("未知会话"), "{err}");
    }

    // 分区内操作正常：user-b 归档自己的会话后从主列表消失、归档列表可见，
    // 且不影响 public 分区的条目。
    svc.archive(&user_b, &in_user_b.id).await.unwrap();
    assert!(
        svc.list(&user_b).await.iter().all(|i| i.id != in_user_b.id),
        "归档后应从 user-b 主列表消失"
    );
    assert!(
        svc.list_archived(&user_b)
            .await
            .iter()
            .any(|i| i.id == in_user_b.id),
        "归档列表应见 user-b 自己的归档"
    );
    assert!(
        svc.list(&public).await.iter().any(|i| i.id == in_public.id),
        "user-b 的归档不应影响 public 分区"
    );

    let _ = std::fs::remove_dir_all(&svc.data_dir);
}

/// 缺省工作区按分区隔离（去进程级全局化的最小断言）。
#[test]
fn default_workspace_for_is_partition_scoped() {
    let dir = std::env::temp_dir().join(format!("ava_server_default_ws_{}", std::process::id()));
    let p1 = UserPartition::for_user(&dir, "11111111-1111-4111-8111-111111111111").unwrap();
    let p2 = UserPartition::for_user(&dir, "22222222-2222-4222-8222-222222222222").unwrap();
    assert_eq!(
        default_workspace_for(&p1),
        p1.workspaces().join(DEFAULT_WORKSPACE_NAME)
    );
    assert_ne!(default_workspace_for(&p1), default_workspace_for(&p2));
}

/// 缺省工作空间目录随会话创建落盘：仅算路径不建目录时，文件树以该路径为根
/// 报 `not a directory`、终端报 `os error 3`（新用户首会话即不可用）。
#[tokio::test]
#[serial]
async fn create_ensures_default_workspace_dir() {
    let svc = test_service("default_ws_created");
    svc.attach_run_host(test_pipeline(&svc));
    let partition = public_partition(&svc);
    let dir = default_workspace_for(&partition);
    let _ = std::fs::remove_dir_all(&dir);

    svc.create(&partition, None, "chat").await.unwrap();
    assert!(dir.is_dir(), "缺省工作空间目录应随会话创建落盘: {}", dir.display());

    let _ = std::fs::remove_dir_all(&svc.data_dir);
}
