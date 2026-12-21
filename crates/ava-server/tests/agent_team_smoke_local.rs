//! 智能体团队冒烟：两成员真实 API 一轮协作（local 供应商，按「真实 API 调用」约定）。
//!
//! 运行方式（需 local 供应商可达）：
//! `cargo test -p ava-server --test agent_team_smoke_local -- --ignored --nocapture`
//!
//! 验证点（消息单一事实源，设计文档 §5 阶段 2）：
//! - 协调日志（`team_sessions.jsonl`）仅承载协调条目（system / god_input /
//!   team_action / member_message），不再出现 member_output / tool_step 抄录副本；
//! - 成员产出事实源为成员 transcript（assistant item 落盘，黑板重建源）；
//! - 回放投影（`AgentTeamService::messages`）与成员 transcript 一一对应：
//!   assistant 消息均带成员归属（sender / team_turn）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ava_harness::tools::ports::{DirectoryRequester, PlanApprover, QuestionAsker};
use ava_harness::transcript::{TranscriptBlock, TranscriptRole};
use ava_server::acp::permissions::DenyApprover;
use ava_server::agent_team::model::WorkdirMode;
use ava_server::agent_team::TeamSession;
use ava_server::{
    AgentManager, AgentTeamService, AgentTeamStore, CoordMode, MemberPhase, MemberRole,
    TaskManager, TeamDef, TeamMember, TeamMode, TeamSummary, WorkspaceTrustStore,
};
use ava_toolkit::{ExpertAgentStore, ExpertDef, ExpertInput, ExpertSource};

/// local 供应商（见项目规范「冒烟测试统一使用 local 供应商」）。
const BASE_URL: &str = "http://127.0.0.1/v1";
const API_KEY: &str = "sk-redacted-for-open-source";
const MODEL: &str = "Qwen3.8-27B";

// ── SessionService 最小桩 ────────────────────────────────────────────────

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

// ── 装配 ─────────────────────────────────────────────────────────────────

/// 临时根目录（data + ws，结束清理）。
fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_team_smoke_{tag}_{}", std::process::id()));
    if dir.exists() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 两成员团队定义（可指定主题与轮数上限）：a=负责人/规划者，b=参与者；Flat。
fn make_team_opts(team_id: &str, topic: &str, max_turns: usize) -> TeamDef {
    TeamDef {
        team_id: team_id.to_string(),
        name: "冒烟团队".into(),
        topic: topic.into(),
        mode: TeamMode::Collaboration,
        coord_mode: CoordMode::Flat,
        members: vec![
            TeamMember {
                member_id: "a".into(),
                name: "负责人".into(),
                role: MemberRole::Planner,
                background: "统筹与拆解".into(),
                agent_id: None,
                model: None,
                is_leader: true,
                session_id: None,
                phase: MemberPhase::Active,
            },
            TeamMember {
                member_id: "b".into(),
                name: "成员B".into(),
                role: MemberRole::Participant,
                background: "执行与建议".into(),
                agent_id: None,
                model: None,
                is_leader: false,
                session_id: None,
                phase: MemberPhase::Active,
            },
        ],
        max_turns,
        created_at: "2026-10-14".into(),
        workspace_path: None,
        workdir_mode: WorkdirMode::TeamsSubdir,
        owner_uid: None,
    }
}

/// 冒烟装配（可指定主题与轮数上限）：SessionService（local 供应商真实
/// OpenAiClient）+ 团队服务 + 团队定义落盘。
struct Fixture {
    root: PathBuf,
    ws: PathBuf,
    partition: ava_harness::transcript::UserPartition,
    service: Arc<AgentTeamService>,
    store: AgentTeamStore,
    team: TeamDef,
}

fn build_fixture_team(tag: &str, topic: &str, max_turns: usize) -> Fixture {
    let root = temp_root(tag);
    let data_dir = root.join("data");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();

    let mut router = ava_server::providers::ProviderRouter::new();
    router.register_openai_route(
        "local",
        MODEL,
        BASE_URL,
        Arc::new(ava_providers::openai_compat::OpenAiClient::new(
            ava_providers::openai_compat::OpenAiConfig::new(BASE_URL, Some(API_KEY.into())),
        )),
    );
    let partition = ava_harness::transcript::UserPartition::public(&data_dir);
    let sessions = Arc::new(ava_server::sessions::SessionService::new(
        data_dir.clone(),
        ava_server::seat::SeatSlot::new(),
        &partition,
        ws.clone(),
        Arc::new(std::sync::Mutex::new(router)),
        vec![],
        None,
        Arc::new(DenyApprover),
        Arc::new(NoAsk),
        Arc::new(NoDir),
        Arc::new(NoPlan),
        format!("local:{MODEL}"),
        Arc::new(NoExperts),
        Arc::new(ava_server::mcp::McpManager::new(&ws, false)),
        Arc::new(ava_server::plugins::PluginManager::new(&data_dir, &ws)),
        None,
        None,
        Arc::new(std::sync::Mutex::new(
            WorkspaceTrustStore::new(&data_dir).unwrap(),
        )),
    ));
    let models = Arc::new(ava_server::providers::ModelStore::load(
        &data_dir,
        Arc::new(std::sync::Mutex::new(
            ava_server::secrets::SecretStore::new(&data_dir).unwrap(),
        )),
    ));
    sessions.attach_run_host(Arc::new(ava_server::memory_pipeline::MemoryPipeline::new(
        Arc::new(std::sync::Mutex::new(
            ava_server::providers::ProviderRouter::new(),
        )),
        models,
    )));

    let service = Arc::new(AgentTeamService::new(
        ws.clone(),
        Arc::new(AgentManager::new(&data_dir)),
        Arc::clone(&sessions),
        Arc::new(TaskManager::new(&data_dir)),
    ));
    let store = AgentTeamStore::new(data_dir, ws.clone(), ws.clone());
    let team = make_team_opts(&format!("team-smoke-{tag}"), topic, max_turns);
    store.save_team(&team).unwrap();
    store
        .upsert_summary(&TeamSummary {
            team_id: team.team_id.clone(),
            name: team.name.clone(),
            topic: team.topic.clone(),
            mode: team.mode,
            status: ava_server::TeamStatus::Idle,
            member_count: team.members.len(),
            created_at: team.created_at.clone(),
        })
        .unwrap();
    store.ensure_team_dirs(&team.team_id).unwrap();
    Fixture {
        root,
        ws,
        partition,
        service,
        store,
        team,
    }
}

/// 缺省装配：单轮一句话改进点团队。
fn build_fixture(tag: &str) -> Fixture {
    build_fixture_team(tag, "用一句话给出「便携咖啡杯」的一个产品改进点", 1)
}

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn team_two_members_single_turn_single_source_of_truth() {
    let f = build_fixture("full");
    let root = f.root.clone();
    let ws = f.ws.clone();
    let store = f.store;
    let team = f.team.clone();
    let service = Arc::clone(&f.service);
    let partition = f.partition;

    // 先订阅事件流，再启动（broadcast 保证启动事件不丢）。
    let mut rx = service.subscribe_team_events(&team.team_id).await;
    service
        .start(&partition, &ws, &team.team_id, /*only*/ None)
        .await
        .unwrap();

    // 消费事件直至终态（finished / stopped），整体 10 分钟兜底超时。
    let mut saw_member_message = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
    loop {
        let event = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("团队运行超时");
        let event = match event {
            Ok(e) => e,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => panic!("团队事件流关闭"),
        };
        if let ava_server::session_run::SessionEvent::Notice { kind, text, .. } = &event {
            match kind.as_str() {
                "team_member_message" => saw_member_message = true,
                "TeamStatus" => {
                    let status = serde_json::from_str::<serde_json::Value>(text).unwrap();
                    if status["status"] == "finished" || status["status"] == "stopped" {
                        println!("团队终态: {status}");
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    assert!(saw_member_message, "运行期应广播过成员消息");

    // ---- 断言 1：协调日志仅协调条目，无抄录副本 ----
    let coordinator: TeamSession = store.team_session(&team.team_id).unwrap();
    let kinds: Vec<&str> = coordinator
        .entries()
        .iter()
        .map(|e| e.kind.as_str())
        .collect();
    println!("协调日志条目: {kinds:?}");
    assert!(kinds.contains(&"system"), "至少含启动系统提示");
    assert!(
        kinds.iter().all(|k| matches!(
            *k,
            "system" | "god_input" | "team_action" | "member_message" | "team_deliverables"
        )),
        "协调日志不得含 member_output / tool_step 抄录副本，实际: {kinds:?}"
    );

    // ---- 断言 2：成员产出事实源为成员 transcript ----
    let members_dir = store.members_dir(&team.team_id);
    let reloaded = store.load_team(&team.team_id).unwrap();
    let mut transcript_assistants = 0usize;
    let mut finals = 0usize;
    for member in &reloaded.members {
        let session_id = member.session_id.as_ref().expect("成员会话身份应已回写");
        let items =
            ava_harness::transcript::read_items(&members_dir.join(format!("{session_id}.jsonl")))
                .expect("成员 transcript 应存在");
        let assistants: Vec<_> = items
            .iter()
            .filter(|it| {
                it.message
                    .as_ref()
                    .is_some_and(|m| m.role == TranscriptRole::Assistant)
            })
            .collect();
        assert!(
            !assistants.is_empty(),
            "成员 {} 应有 assistant 产出",
            member.member_id
        );
        transcript_assistants += assistants.len();
        finals += assistants
            .iter()
            .filter(|it| {
                !it.message
                    .as_ref()
                    .unwrap()
                    .content
                    .iter()
                    .any(|b| matches!(b, TranscriptBlock::ToolUse { .. }))
            })
            .count();
    }
    println!("成员 assistant 条目: {transcript_assistants}，其中收尾文本: {finals}");
    assert!(finals >= 1, "至少一名成员应产出收尾文本（黑板语义）");

    // ---- 断言 3：回放投影与成员 transcript 一一对应 ----
    let dtos = service.messages(&partition, &ws, &team.team_id).unwrap();
    let assistants: Vec<_> = dtos.iter().filter(|m| m.role == "assistant").collect();
    assert_eq!(
        assistants.len(),
        transcript_assistants,
        "投影 assistant 数应与成员 transcript assistant 条目数一致"
    );
    let names: Vec<&str> = reloaded.members.iter().map(|m| m.name.as_str()).collect();
    for m in &assistants {
        let sender = m.sender.as_deref().expect("assistant 消息应带成员归属");
        assert!(names.contains(&sender), "sender {sender} 应为团队成员");
        assert!(m.team_turn.is_some_and(|t| t >= 1), "team_turn 应 ≥ 1");
        assert!(m.subagent.is_some(), "assistant 消息应带 subagent 归属");
    }
    println!(
        "回放投影消息 {} 条，其中 assistant {} 条",
        dtos.len(),
        assistants.len()
    );

    let _ = std::fs::remove_dir_all(&root);
}

/// 群聊模型冒烟：用户消息成员化（人类用户与智能体成员同构）。
///
/// 验证点：
/// - 停止态发送：消息以 `member_message` + `member_id=user` 落团队消息流（不再
///   走 `god_input` 特殊通道），并广播 `team_user_message`（offline=true）；
/// - 自动启动后运行中发送：消息同样落流（`member_id=user`），广播 offline=false；
/// - 回放投影：用户消息投影为 `role=user`（与主界面对话一致的用户气泡）；
/// - 成员黑板可见：用户消息以 `[用户消息]` 行进入成员输入（由协调日志映射）。
#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn team_user_message_is_member_ized() {
    let f = build_fixture("groupchat");
    let root = f.root.clone();
    let ws = f.ws.clone();
    let store = f.store;
    let team = f.team.clone();
    let service = Arc::clone(&f.service);
    let partition = f.partition;

    let mut rx = service.subscribe_team_events(&team.team_id).await;

    // ---- 停止态发送：落流 + 广播 + 自动启动 ----
    service
        .send_intervention(&partition, &ws, &team.team_id, "请优先给出成本最低的改进点")
        .await
        .unwrap();

    let mut saw_offline_user_message = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
    loop {
        let event = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("团队运行超时");
        let event = match event {
            Ok(e) => e,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => panic!("团队事件流关闭"),
        };
        if let ava_server::session_run::SessionEvent::Notice { kind, text, .. } = &event {
            match kind.as_str() {
                "team_user_message" => {
                    let payload = serde_json::from_str::<serde_json::Value>(text).unwrap();
                    assert_eq!(
                        payload["sender_id"], "user",
                        "用户消息 sender 应为用户成员身份"
                    );
                    if payload["offline"] == true {
                        saw_offline_user_message = true;
                    }
                }
                "TeamStatus" => {
                    let status = serde_json::from_str::<serde_json::Value>(text).unwrap();
                    if status["status"] == "finished"
                        || status["status"] == "stopped"
                        || status["status"] == "finished_with_errors"
                    {
                        println!("团队终态: {status}");
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    assert!(
        saw_offline_user_message,
        "停止态发送应广播 offline=true 的用户消息"
    );

    // ---- 断言 1：消息流中用户消息为 member_message + member_id=user ----
    let coordinator: TeamSession = store.team_session(&team.team_id).unwrap();
    let user_entries: Vec<_> = coordinator
        .entries()
        .iter()
        .filter(|e| e.kind == "member_message" && e.member_id.as_deref() == Some("user"))
        .collect();
    assert_eq!(
        user_entries.len(),
        1,
        "用户消息应以 member_message 落流恰好一次"
    );
    assert_eq!(user_entries[0].text, "请优先给出成本最低的改进点");
    assert!(
        !coordinator.entries().iter().any(|e| e.kind == "god_input"),
        "用户消息不应再走 god_input 特殊通道"
    );

    // ---- 断言 2：回放投影为用户角色消息 ----
    let dtos = service.messages(&partition, &ws, &team.team_id).unwrap();
    let user_msgs: Vec<_> = dtos
        .iter()
        .filter(|m| m.role == "user" && m.content == "请优先给出成本最低的改进点")
        .collect();
    assert_eq!(user_msgs.len(), 1, "投影应含恰好一条用户消息");
    assert_eq!(user_msgs[0].sender.as_deref(), Some("用户"));

    let _ = std::fs::remove_dir_all(&root);
}

/// 并发启动冒烟：3 个并发 `start` 经启动互斥串行化，仅产生一次运行启动广播
/// （无双 drive）。验证点：
/// - 并发 start 全部 `Ok`（后到者幂等返回）；
/// - 无 turn 字段的初始 `TeamStatus running` 广播恰好 1 次（TeamRuntime::start
///   每次装配都会广播一次，双启动必然 ≥ 2）；
/// - 运行正常收敛（finished / stopped）且广播过成员消息。
#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn team_concurrent_start_yields_single_drive() {
    let f = build_fixture("concurrent");
    let ws = f.ws.clone();
    let team_id = f.team.team_id.clone();

    // 先订阅事件流，再并发启动（broadcast 保证事件不丢）。
    let mut rx = f.service.subscribe_team_events(&team_id).await;
    let (r1, r2, r3) = tokio::join!(
        f.service.start(&f.partition, &ws, &team_id, /*only*/ None),
        f.service.start(&f.partition, &ws, &team_id, /*only*/ None),
        f.service.start(&f.partition, &ws, &team_id, /*only*/ None),
    );
    r1.unwrap();
    r2.unwrap();
    r3.unwrap();

    // 消费事件直至终态，统计初始 running 广播次数。
    let mut initial_running = 0usize;
    let mut saw_member_message = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
    loop {
        let event = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("团队运行超时");
        let event = match event {
            Ok(e) => e,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => panic!("团队事件流关闭"),
        };
        if let ava_server::session_run::SessionEvent::Notice { kind, text, .. } = &event {
            match kind.as_str() {
                "team_member_message" => saw_member_message = true,
                "TeamStatus" => {
                    let status = serde_json::from_str::<serde_json::Value>(text).unwrap();
                    if status["status"] == "running" && status["turn"].is_null() {
                        initial_running += 1;
                    }
                    if status["status"] == "finished"
                        || status["status"] == "stopped"
                        || status["status"] == "finished_with_errors"
                    {
                        println!("团队终态: {status}");
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    assert!(saw_member_message, "运行期应广播过成员消息");
    assert_eq!(
        initial_running, 1,
        "并发 start 应串行化为一次启动（初始 running 广播恰好 1 次）"
    );

    let _ = std::fs::remove_dir_all(&f.root);
}

/// 交付宣告冒烟：成员经 Present 宣告交付物，宣告进入团队消息流与黑板（复用
/// 两成员装配，轮数提升为 4）。
///
/// 验证点：
/// - 运行期广播 `team_deliverables`（files 非空，live 链路）；
/// - 协调日志持久化 `team_deliverables` 条目（载荷可解析、files 非空）；
/// - 回放投影含 notice kind=team_deliverables（消息流，历史回读不丢）；
/// - 成员黑板可见：`coord_board_line` 映射 `[交付宣告]` 行（单测覆盖），此处
///   抽检成员 transcript 是否出现该行（宣告后仍有后续轮次时的端到端证据）。
#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn team_present_deliverables_flow() {
    let f = build_fixture_team(
        "present",
        "为「便携咖啡杯」提出一个产品改进点：把你的分析结论写入团队工作空间文件 improvement.md（用写文件工具创建），写完后用 Present 工具把该文件宣告为交付物，并用 TeamSendMessage 向队友发布你的结论。",
        2,
    );
    let root = f.root.clone();
    let ws = f.ws.clone();
    let store = f.store;
    let team = f.team.clone();
    let service = Arc::clone(&f.service);
    let partition = f.partition;

    let mut rx = service.subscribe_team_events(&team.team_id).await;
    service
        .start(&partition, &ws, &team.team_id, /*only*/ None)
        .await
        .unwrap();

    let mut saw_deliverables_broadcast = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1800);
    loop {
        let event = match tokio::time::timeout_at(deadline, rx.recv()).await {
            // 兜底超时不致命：真实 API 长回合（单成员回合可超 10 分钟）可能超出
            // 测试预算，交付链路断言不依赖终态——告警后直接进入断言。
            Err(_) => {
                println!("警告：1800s 兜底超时仍未终态（真实 API 长回合），直接进入交付链路断言");
                break;
            }
            Ok(Ok(e)) => e,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => panic!("团队事件流关闭"),
        };
        if let ava_server::session_run::SessionEvent::Notice { kind, text, .. } = &event {
            match kind.as_str() {
                "team_deliverables" => {
                    let payload = serde_json::from_str::<serde_json::Value>(text).unwrap();
                    if payload["files"].as_array().is_some_and(|f| !f.is_empty()) {
                        saw_deliverables_broadcast = true;
                        println!("交付宣告广播: {payload}");
                    }
                }
                "TeamStatus" => {
                    let status = serde_json::from_str::<serde_json::Value>(text).unwrap();
                    if status["status"] == "finished"
                        || status["status"] == "stopped"
                        || status["status"] == "finished_with_errors"
                    {
                        println!("团队终态: {status}");
                        break;
                    }
                }
                _ => {}
            }
        }
    }

    // ---- 断言 1：运行期广播过交付宣告（files 非空） ----
    assert!(
        saw_deliverables_broadcast,
        "运行期应广播过 team_deliverables"
    );

    // ---- 断言 2：协调日志持久化条目可解析且 files 非空 ----
    let coordinator: TeamSession = store.team_session(&team.team_id).unwrap();
    let entries: Vec<_> = coordinator
        .entries()
        .iter()
        .filter(|e| e.kind == "team_deliverables")
        .collect();
    assert!(!entries.is_empty(), "交付宣告应持久化进协调日志");
    for entry in &entries {
        let payload =
            serde_json::from_str::<serde_json::Value>(&entry.text).expect("交付宣告载荷应为 JSON");
        let files = payload["files"].as_array().expect("files 数组");
        assert!(!files.is_empty(), "交付宣告 files 不应为空");
        println!(
            "持久化宣告: member={:?} turn={:?} files={}",
            entry.name, entry.turn, payload["files"]
        );
    }

    // ---- 断言 3：回放投影含交付宣告 notice（消息流） ----
    let dtos = service.messages(&partition, &ws, &team.team_id).unwrap();
    assert!(
        dtos.iter().any(|m| {
            m.role == "notice"
                && m.notice
                    .as_ref()
                    .is_some_and(|n| n.kind == "team_deliverables")
        }),
        "回放投影应含 notice kind=team_deliverables"
    );

    // ---- 端到端抽检：宣告轮次早于末轮时，后续轮次的成员输入黑板应出现 [交付宣告] 行 ----
    let members_dir = store.members_dir(&team.team_id);
    let reloaded = store.load_team(&team.team_id).unwrap();
    let mut board_visible = false;
    for member in &reloaded.members {
        let Some(session_id) = member.session_id.as_deref() else {
            continue;
        };
        let items =
            ava_harness::transcript::read_items(&members_dir.join(format!("{session_id}.jsonl")));
        if let Ok(items) = items {
            if items.iter().any(|it| {
                it.message.as_ref().is_some_and(|m| {
                    m.role == TranscriptRole::User
                        && m.content.iter().any(|b| {
                            matches!(b, TranscriptBlock::Text { text } if text.contains("[交付宣告]"))
                        })
                })
            }) {
                board_visible = true;
            }
        }
    }
    println!("成员 transcript 是否出现 [交付宣告] 黑板行: {board_visible}");
    // 条件硬断言：宣告发生在 turn 1（≤2 轮的团队必有一次 turn 2 输入重放宣告）。
    let announce_min_turn = entries.iter().filter_map(|e| e.turn).min();
    let last_entry_turn = coordinator.entries().iter().filter_map(|e| e.turn).max();
    if let (Some(min_t), Some(max_t)) = (announce_min_turn, last_entry_turn) {
        if min_t < max_t {
            assert!(
                board_visible,
                "宣告后的后续轮次成员输入应含 [交付宣告] 黑板行"
            );
        }
    }

    let _ = std::fs::remove_dir_all(&root);
}
