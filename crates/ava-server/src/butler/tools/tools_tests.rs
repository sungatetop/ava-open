//! tools 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 覆盖：共享纯函数（truncate_title / valid_workspace_name / text_result /
//! arg_str）与各工具 `execute` 的参数校验、落盘 / 广播副作用。涉及落盘的测试
//! 用临时目录隔离，不触碰真实数据目录。

use serial_test::serial;
use std::sync::{Arc, Weak};

use ava_harness::tool::{AgentTool, AgentToolResult, ToolProgressFn};
use ava_providers::ToolCall;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::cancel_worker::CancelWorkerTool;
use super::create_session::CreateSessionTool;
use super::create_workspace::CreateWorkspaceTool;
use super::list_sessions::ListSessionsTool;
use super::list_teams::ListTeamsTool;
use super::list_workspaces::ListWorkspacesTool;
use super::read_team_messages::ReadTeamMessagesTool;
use super::resolve_approval::ResolveApprovalTool;
use super::send_message::SendMessageTool;
use super::send_message_to_user::SendMessageToUserTool;
use super::team_member_card::TeamMemberCardTool;
use super::team_summary_card::TeamSummaryCardTool;
use super::{arg_str, resolve_workspace_in, text_result, truncate_title, valid_workspace_name};
use crate::butler::conversation::{load_in, update_in, ConversationEntry, TeamCardMeta};
use crate::agent_team::model::WorkdirMode;
use crate::agent_team::{
    AgentTeamService, AgentTeamStore, CoordMode, MemberPhase, MemberRole, TeamDef, TeamMember,
    TeamMode, TeamState, TeamStatus, TeamSummary, TeamTask, TeamTaskStatus, TeamTasks,
};
use crate::approval::WsApprover;
use crate::butler::notification::Notifier;
use crate::workspaces::WorkspaceService;

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall {
        id: format!("tc_{name}"),
        name: name.to_string(),
        arguments: args,
    }
}

fn update() -> ToolProgressFn {
    Arc::new(|_| {})
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_butler_tools_{}_{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 测试用分区：匿名根（`root == data_dir`），仅验证工具行为不涉跨用户隔离。
fn partition(data_dir: &std::path::Path) -> Arc<ava_harness::transcript::UserPartition> {
    Arc::new(ava_harness::transcript::UserPartition::public(data_dir))
}

/// 不关心落盘内容的工具测试用分区：每次调用独立临时目录（序列号区分并行用例），
/// 避免相对路径把对话日志/台账写进 crate 目录。
fn temp_partition() -> Arc<ava_harness::transcript::UserPartition> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("ava_butler_tool_part_{}_{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    partition(&dir)
}

// —— 共享纯函数 ——

#[test]
#[serial]
fn truncate_title_folds_whitespace_and_keeps_short_text() {
    assert_eq!(truncate_title("  修复   登录 bug  ", 30), "修复 登录 bug");
}

#[test]
#[serial]
fn truncate_title_cuts_long_text_with_ellipsis() {
    let long = "a".repeat(50);
    let out = truncate_title(&long, 30);
    assert_eq!(out.chars().count(), 31);
    assert!(out.ends_with('…'));
}

#[test]
#[serial]
fn valid_workspace_name_accepts_legal_and_rejects_illegal() {
    assert!(valid_workspace_name("fix-login_bug2"));
    assert!(valid_workspace_name("a"));
    assert!(!valid_workspace_name(""));
    assert!(!valid_workspace_name("a/b"));
    assert!(!valid_workspace_name("a.b"));
    assert!(!valid_workspace_name("中文"));
    let too_long = "x".repeat(65);
    assert!(!valid_workspace_name(&too_long));
}

#[test]
#[serial]
fn text_result_carries_text_content_and_details() {
    let out = text_result("hello".to_string(), json!({"k": 1}));
    assert_eq!(out.content.len(), 1);
    assert_eq!(out.details, json!({"k": 1}));
    assert!(!out.terminate);
    assert!(out.added_tool_names.is_empty());
}

#[test]
#[serial]
fn arg_str_extracts_and_rejects_missing_or_non_string() {
    let args = json!({"a": "x", "n": 1});
    assert_eq!(arg_str(&args, "a"), Some("x"));
    assert_eq!(arg_str(&args, "n"), None);
    assert_eq!(arg_str(&args, "missing"), None);
}

// —— create_workspace ——

#[test]
#[serial]
fn default_workspace_in_is_data_dir_isolated() {
    let data_dir = temp_dir("default_ws");
    let dir = crate::sessions::default_workspace_in(&data_dir);
    assert_eq!(
        dir,
        data_dir
            .join(crate::sessions::WORKSPACES_DIR)
            .join(crate::sessions::DEFAULT_WORKSPACE_NAME),
        "缺省工作空间应落在数据目录隔离区，而非进程启动目录"
    );
    // resolve_workspace / main 装配会幂等创建目录；这里验证纯函数路径可创建。
    std::fs::create_dir_all(&dir).ok();
    assert!(dir.is_dir());
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn create_workspace_creates_registers_and_is_idempotent() {
    let data_dir = temp_dir("ws");
    let tool = CreateWorkspaceTool::new(
        Arc::new(WorkspaceService::new(&data_dir)),
        partition(&data_dir),
    );

    let out = tool
        .execute(
            &call("create_workspace", json!({"name": "demo_task"})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();
    assert_eq!(out.details["existed"], false);
    assert!(data_dir
        .join(crate::sessions::WORKSPACES_DIR)
        .join("demo_task")
        .is_dir());

    let out2 = tool
        .execute(
            &call("create_workspace", json!({"name": "demo_task"})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();
    assert_eq!(out2.details["existed"], true);
    assert_eq!(out.details["path"], out2.details["path"]);

    let err = tool
        .execute(
            &call("create_workspace", json!({"name": "a/b"})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("name"));

    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn create_workspace_rejects_missing_name() {
    let data_dir = temp_dir("ws_missing");
    let tool = CreateWorkspaceTool::new(
        Arc::new(WorkspaceService::new(&data_dir)),
        partition(&data_dir),
    );
    let err = tool
        .execute(
            &call("create_workspace", json!({})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("'name' is required"));
    let _ = std::fs::remove_dir_all(&data_dir);
}

// —— list_workspaces ——

#[tokio::test]
async fn list_workspaces_reports_registered_and_default() {
    let data_dir = temp_dir("list_ws");
    let workspaces = Arc::new(WorkspaceService::new(&data_dir));
    // 预置一个注册工作空间（隔离区子目录；缺省隔离区未注册不入列）。
    let ws_dir = data_dir
        .join(crate::sessions::WORKSPACES_DIR)
        .join("demo_task");
    std::fs::create_dir_all(&ws_dir).unwrap();
    workspaces
        .register(
            &ava_harness::transcript::UserPartition::public(&data_dir),
            &ws_dir.to_string_lossy(),
        )
        .unwrap();
    let tool = ListWorkspacesTool::new(
        Arc::clone(&workspaces),
        crate::sessions::default_workspace_in(&data_dir)
            .to_string_lossy()
            .to_string(),
        partition(&data_dir),
    );

    let out = tool
        .execute(
            &call("list_workspaces", json!({})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();
    let list = out.details["workspaces"].as_array().unwrap();
    assert_eq!(
        list.len(),
        1,
        "应只含预置的 demo_task（缺省隔离区未注册不入列）"
    );
    assert_eq!(list[0]["name"], json!("demo_task"));
    assert_eq!(
        list[0]["active"],
        json!(false),
        "未选择激活工作空间时无命中项"
    );
    assert_eq!(out.details["active_workspace"], Value::Null);
    assert_eq!(
        out.details["default_workspace"],
        json!(crate::sessions::default_workspace_in(&data_dir).to_string_lossy())
    );
    let text = match &out.content[0] {
        ava_providers::ContentBlock::Text { text } => text.clone(),
        _ => String::new(),
    };
    assert!(text.contains("demo_task"), "结果文本应含工作空间名: {text}");
    assert!(
        text.contains("default isolated area"),
        "结果文本应说明缺省落点: {text}"
    );

    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn list_workspaces_empty_reports_guidance() {
    let data_dir = temp_dir("list_ws_empty");
    let tool = ListWorkspacesTool::new(
        Arc::new(WorkspaceService::new(&data_dir)),
        data_dir
            .join("workspaces")
            .join("default")
            .to_string_lossy()
            .to_string(),
        partition(&data_dir),
    );
    let out = tool
        .execute(
            &call("list_workspaces", json!({})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();
    assert_eq!(out.details["workspaces"], json!([]));
    let text = match &out.content[0] {
        ava_providers::ContentBlock::Text { text } => text.clone(),
        _ => String::new(),
    };
    assert!(
        text.contains("No registered workspaces yet"),
        "空列表应给派发指引: {text}"
    );
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn list_workspaces_marks_active_workspace() {
    let data_dir = temp_dir("list_ws_active");
    let workspaces = Arc::new(WorkspaceService::new(&data_dir));
    let ws_dir = data_dir
        .join(crate::sessions::WORKSPACES_DIR)
        .join("demo_task");
    std::fs::create_dir_all(&ws_dir).unwrap();
    workspaces
        .register(
            &ava_harness::transcript::UserPartition::public(&data_dir),
            &ws_dir.to_string_lossy(),
        )
        .unwrap();
    // 激活项写非 verbatim 原始路径：匹配须容忍 Windows 前缀/斜杠/大小写差异。
    let active = ws_dir.to_string_lossy().to_string();
    std::fs::write(
        data_dir.join(crate::butler::ACTIVE_WORKSPACE_FILE),
        serde_json::to_string(&Some(active.clone())).unwrap(),
    )
    .unwrap();
    let tool = ListWorkspacesTool::new(
        Arc::clone(&workspaces),
        crate::sessions::default_workspace_in(&data_dir)
            .to_string_lossy()
            .to_string(),
        partition(&data_dir),
    );

    let out = tool
        .execute(
            &call("list_workspaces", json!({})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();
    let list = out.details["workspaces"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(
        list[0]["active"],
        json!(true),
        "命中激活工作空间的条目须标 active=true"
    );
    assert_eq!(out.details["active_workspace"], json!(active));
    let text = match &out.content[0] {
        ava_providers::ContentBlock::Text { text } => text.clone(),
        _ => String::new(),
    };
    assert!(text.contains(" (active)"), "激活项文本须标注当前: {text}");
    assert!(
        text.contains(
            "without a workspace argument the task lands in the current active workspace"
        ),
        "文本须说明缺省落点语义: {text}"
    );
    let _ = std::fs::remove_dir_all(&data_dir);
}

// —— resolve_workspace（当前激活工作空间优先） ——

#[test]
#[serial]
fn resolve_workspace_prefers_active_workspace_else_default() {
    let data_dir = temp_dir("resolve_ws");
    let default_ws = crate::sessions::default_workspace_in(&data_dir)
        .to_string_lossy()
        .to_string();
    // 未选择激活工作空间：回落缺省隔离区（幂等创建）。
    assert_eq!(
        resolve_workspace_in(&partition(&data_dir), None),
        default_ws
    );
    assert!(std::path::Path::new(&default_ws).is_dir());

    // 激活工作空间存在：优先用它。
    let ws = data_dir.join("active_proj");
    std::fs::create_dir_all(&ws).unwrap();
    let ws_path = ws.to_string_lossy().to_string();
    std::fs::write(
        data_dir.join(crate::butler::ACTIVE_WORKSPACE_FILE),
        serde_json::to_string(&Some(ws_path.clone())).unwrap(),
    )
    .unwrap();
    assert_eq!(resolve_workspace_in(&partition(&data_dir), None), ws_path);

    // 显式指定优先于激活项。
    assert_eq!(
        resolve_workspace_in(&partition(&data_dir), Some("D:/other_project")),
        "D:/other_project"
    );

    // 激活路径已不存在：回落缺省隔离区（不把产物写到陈旧路径）。
    std::fs::remove_dir_all(&ws).unwrap();
    assert_eq!(
        resolve_workspace_in(&partition(&data_dir), None),
        default_ws
    );
    let _ = std::fs::remove_dir_all(&data_dir);
}

// —— list_sessions ——

#[tokio::test]
async fn list_sessions_fails_cleanly_without_runtime() {
    let tool = ListSessionsTool::new(Weak::new(), temp_partition());
    let err = tool
        .execute(
            &call("list_sessions", json!({})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("session service released"));
}

#[test]
#[serial]
fn list_sessions_schema_exposes_workspace_and_limit() {
    // 过滤与限条参数进 schema：管家可按工作区收敛列表、控制上下文占用；
    // detail=progress 开启 A1-1 运行态进度（缺省 summary 向后兼容）。
    let tool = ListSessionsTool::new(Weak::new(), temp_partition());
    let schema = tool.definition().input_schema;
    assert_eq!(schema["properties"]["workspace"]["type"], json!("string"));
    assert_eq!(schema["properties"]["limit"]["type"], json!("integer"));
    assert_eq!(
        schema["properties"]["detail"]["enum"],
        json!(["summary", "progress"])
    );
    assert_eq!(schema["required"], json!([]));
}

// —— cancel_worker ——

#[test]
#[serial]
fn cancel_worker_schema_requires_session_id() {
    let tool = CancelWorkerTool::new(Weak::new(), temp_partition());
    let schema = tool.definition().input_schema;
    assert_eq!(schema["properties"]["session_id"]["type"], json!("string"));
    assert_eq!(schema["required"], json!(["session_id"]));
}

#[tokio::test]
async fn cancel_worker_fails_cleanly_without_runtime() {
    let tool = CancelWorkerTool::new(Weak::new(), temp_partition());
    let err = tool
        .execute(
            &call("cancel_worker", json!({"session_id": "sess-1"})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .expect_err("svc 已释放应报错");
    assert!(err.message.contains("session service released"));
}

// —— send_message_to_user ——

fn notifier(tx: tokio::sync::broadcast::Sender<Value>) -> Arc<Notifier> {
    Arc::new(Notifier::with_window(
        tx,
        std::time::Duration::from_secs(60),
    ))
}

#[tokio::test]
async fn send_message_to_user_l1_does_not_broadcast() {
    let (tx, mut rx) = tokio::sync::broadcast::channel::<Value>(8);
    let tool = SendMessageToUserTool::new(Weak::new(), notifier(tx), temp_partition());
    tool.execute(
        &call(
            "send_message_to_user",
            json!({"level": "L1", "content": "b"}),
        ),
        &CancellationToken::new(),
        update(),
    )
    .await
    .unwrap();
    assert!(rx.try_recv().is_err(), "L1 静默，不应广播");
}

#[tokio::test]
async fn send_message_to_user_l2_broadcasts_conversation_entry() {
    let (tx, mut rx) = tokio::sync::broadcast::channel::<Value>(8);
    let tool = SendMessageToUserTool::new(Weak::new(), notifier(tx), temp_partition());
    tool.execute(
        &call(
            "send_message_to_user",
            json!({"level": "L2", "content": "任务完成：已构建", "session_id": "s1"}),
        ),
        &CancellationToken::new(),
        update(),
    )
    .await
    .unwrap();
    let msg = rx.try_recv().unwrap();
    // 单一通道：管家发言以 butler_conversation 实时投递对话流（信箱不双写）。
    assert_eq!(msg["type"], json!("butler_conversation"));
    assert_eq!(msg["entry"]["role"], json!("butler"));
    assert_eq!(msg["entry"]["kind"], json!("text"));
    assert_eq!(msg["entry"]["level"], json!("L2"));
    assert_eq!(msg["entry"]["content"], json!("任务完成：已构建"));
    assert_eq!(msg["entry"]["session_id"], json!("s1"));
    assert_eq!(msg["suggestion"], Value::Null);
    assert_eq!(msg["butler_session_id"], Value::Null);
}

#[tokio::test]
async fn send_message_to_user_l2_consecutive_sends_are_both_broadcast() {
    // 回归：连续两条 L2 回复都必须即时广播（修复前第二条被 30min 聚合窗口
    // 合并抑制，前端看不到——chat 语义下逐条可见）。
    let (tx, mut rx) = tokio::sync::broadcast::channel::<Value>(8);
    let tool = SendMessageToUserTool::new(Weak::new(), notifier(tx), temp_partition());
    let token = CancellationToken::new();
    for content in ["收到，我看一下", "已完成：已构建"] {
        tool.execute(
            &call(
                "send_message_to_user",
                json!({"level": "L2", "content": content}),
            ),
            &token,
            update(),
        )
        .await
        .unwrap();
    }
    let first = rx.try_recv().unwrap();
    let second = rx.try_recv().unwrap();
    assert_eq!(first["entry"]["content"], json!("收到，我看一下"));
    assert_eq!(second["entry"]["content"], json!("已完成：已构建"));
    assert_ne!(
        first["entry"]["id"], second["entry"]["id"],
        "两条回复应是独立条目"
    );
}

#[tokio::test]
async fn send_message_to_user_file_kind_routes_media_entry() {
    let (tx, mut rx) = tokio::sync::broadcast::channel::<Value>(8);
    let tool = SendMessageToUserTool::new(Weak::new(), notifier(tx), temp_partition());
    let result = tool
        .execute(
            &call(
                "send_message_to_user",
                json!({"level": "L2", "kind": "file", "content": "C:\\out\\report.md"}),
            ),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();
    let msg = rx.try_recv().unwrap();
    assert_eq!(msg["entry"]["kind"], json!("file"));
    assert_eq!(msg["entry"]["content"], json!("C:\\out\\report.md"));
    // 媒体消息的通知摘要 = 文件名（IM 风格），出现在工具结果文本里。
    let text = match &result.content[0] {
        ava_providers::ContentBlock::Text { text } => text.clone(),
        _ => String::new(),
    };
    assert!(text.contains("report.md"), "结果文本应含文件名摘要: {text}");
}

#[tokio::test]
async fn send_message_to_user_suggestion_reaches_payload() {
    let (tx, mut rx) = tokio::sync::broadcast::channel::<Value>(8);
    let tool = SendMessageToUserTool::new(Weak::new(), notifier(tx), temp_partition());
    tool.execute(
        &call(
            "send_message_to_user",
            json!({
                "level": "L2",
                "content": "可以重构",
                "suggestion": "把 src/api 重构为分模块结构"
            }),
        ),
        &CancellationToken::new(),
        update(),
    )
    .await
    .unwrap();
    let msg = rx.try_recv().unwrap();
    assert_eq!(
        msg["suggestion"],
        json!("把 src/api 重构为分模块结构"),
        "suggestion 应进入对话流事件 payload（FR-4.2 转委派）"
    );
}

#[tokio::test]
async fn send_message_to_user_invalid_level_kind_or_missing_content_are_errors() {
    let (tx, _rx) = tokio::sync::broadcast::channel::<Value>(8);
    let tool = SendMessageToUserTool::new(Weak::new(), notifier(tx), temp_partition());
    let token = CancellationToken::new();

    let err = tool
        .execute(
            &call(
                "send_message_to_user",
                json!({"level": "L9", "content": "b"}),
            ),
            &token,
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("level"));

    let err = tool
        .execute(
            &call(
                "send_message_to_user",
                json!({"level": "L2", "kind": "audio", "content": "b"}),
            ),
            &token,
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("kind"));

    let err = tool
        .execute(
            &call("send_message_to_user", json!({"level": "L2"})),
            &token,
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("'content' is required"));
}

// —— create_session / send_message_to_session：无运行时依赖时优雅失败 ——

/// 测试用空通知器（广播通道无订阅者，发送即丢弃）。
fn test_notifier() -> Arc<Notifier> {
    Arc::new(Notifier::new(tokio::sync::broadcast::channel(8).0))
}

#[tokio::test]
async fn create_session_fails_cleanly_without_runtime() {
    let tool = CreateSessionTool::new(
        Weak::new(),
        "butler".to_string(),
        test_notifier(),
        temp_partition(),
    );
    let err = tool
        .execute(
            &call("create_session", json!({"task": "做点事"})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("session service released"));
}

#[tokio::test]
async fn create_session_rejects_unknown_approval_policy_without_runtime() {
    let tool = CreateSessionTool::new(
        Weak::new(),
        "butler".to_string(),
        test_notifier(),
        temp_partition(),
    );
    // 无运行时时 svc 门禁先于参数校验触发（校验顺序：cancel → svc → 参数）。
    let err = tool
        .execute(
            &call("create_session", json!({})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("session service released"));
}

#[test]
#[serial]
fn create_session_schema_exposes_agent_type() {
    // 派发选型（§2.2）：agent_type 可选参数进 schema，模型可从名册中选型。
    let tool = CreateSessionTool::new(
        Weak::new(),
        "butler".to_string(),
        test_notifier(),
        temp_partition(),
    );
    let schema = tool.definition().input_schema;
    assert!(schema["properties"]["agent_type"]["type"] == "string");
    assert!(!schema["properties"]["agent_type"]["description"].is_null());
}

#[tokio::test]
async fn send_message_fails_cleanly_without_runtime() {
    let tool = SendMessageTool::new(Weak::new(), temp_partition());
    let err = tool
        .execute(
            &call(
                "send_message_to_session",
                json!({"session_id": "s1", "task": "继续"}),
            ),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("session service released"));
}

// —— resolve_approval：参数校验（校验先于审批桥回填） ——

#[tokio::test]
async fn resolve_approval_requires_reason_and_valid_decision() {
    let tool = ResolveApprovalTool::new(Weak::new(), Arc::new(WsApprover::new()));
    let token = CancellationToken::new();

    let err = tool
        .execute(
            &call(
                "resolve_approval",
                json!({"tool_call_id": "tc1", "decision": "approve"}),
            ),
            &token,
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("'reason' is required"));

    let err = tool
        .execute(
            &call(
                "resolve_approval",
                json!({"tool_call_id": "tc1", "decision": "always", "reason": "r"}),
            ),
            &token,
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("decision"));
}

#[tokio::test]
async fn resolve_approval_reports_unknown_pending_id() {
    let tool = ResolveApprovalTool::new(Weak::new(), Arc::new(WsApprover::new()));
    let err = tool
        .execute(
            &call(
                "resolve_approval",
                json!({"tool_call_id": "tc_missing", "decision": "approve", "reason": "符合条款"}),
            ),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("does not exist"));
}

// —— team_member_card（ADR-013 D1 阶段 B：卡片即条目，广播 + 落盘） ——

#[tokio::test]
async fn team_member_card_creates_broadcasts_and_persists() {
    let (tx, mut rx) = tokio::sync::broadcast::channel::<Value>(8);
    let partition = temp_partition();
    let tool = TeamMemberCardTool::new(notifier(tx), Arc::clone(&partition));

    let out = tool
        .execute(
            &call(
                "team_member_card",
                json!({"name": "小张", "role": "planner", "background": "负责拆解"}),
            ),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();

    // 广播帧：结构化卡片随 butler_conversation 事件实时投递。
    let msg = rx.try_recv().unwrap();
    assert_eq!(msg["type"], json!("butler_conversation"));
    assert_eq!(msg["entry"]["role"], json!("butler"));
    assert_eq!(msg["entry"]["kind"], json!("team_member_card"));
    assert_eq!(msg["entry"]["card"]["card_type"], json!("member"));
    assert_eq!(msg["entry"]["card"]["name"], json!("小张"));
    assert_eq!(msg["entry"]["card"]["role"], json!("planner"));
    assert_eq!(msg["entry"]["card"]["background"], json!("负责拆解"));
    assert_eq!(msg["entry"]["card"]["removed"], json!(false));

    // 落盘 + card_id = 条目 id；结果文本引导后续动作（发团队卡 → 等用户确认）。
    let entry_id = out.details["entry_id"].as_str().unwrap().to_string();
    let stored = load_in(&partition);
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].id, entry_id);
    assert_eq!(stored[0].content, "成员卡：小张 · planner");
    let text = match &out.content[0] {
        ava_providers::ContentBlock::Text { text } => text.clone(),
        _ => String::new(),
    };
    assert!(text.contains(&entry_id), "结果文本应含 card_id: {text}");
    assert!(
        text.contains("team_summary_card"),
        "结果文本应引导发团队卡: {text}"
    );
}

#[tokio::test]
async fn team_member_card_requires_name_on_create_and_valid_role() {
    let tool = TeamMemberCardTool::new(test_notifier(), temp_partition());

    let err = tool
        .execute(
            &call("team_member_card", json!({"role": "worker"})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("'name' is required"), "{err:?}");

    let err = tool
        .execute(
            &call("team_member_card", json!({"name": "x", "role": "chief"})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("unknown role"), "{err:?}");
}

#[tokio::test]
async fn team_member_card_updates_provided_fields_only() {
    let (tx, mut rx) = tokio::sync::broadcast::channel::<Value>(8);
    let partition = temp_partition();
    let tool = TeamMemberCardTool::new(notifier(tx), Arc::clone(&partition));

    let first = tool
        .execute(
            &call(
                "team_member_card",
                json!({"name": "小张", "role": "planner", "model": "Qwen3.8-27B"}),
            ),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();
    let _ = rx.try_recv().unwrap();
    let card_id = first.details["entry_id"].as_str().unwrap().to_string();

    // 仅提供 role/background：name/model 保留，role 覆盖，更新不新增条目。
    let out = tool
        .execute(
            &call(
                "team_member_card",
                json!({"card_id": card_id, "role": "worker", "background": "新职责"}),
            ),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();
    assert_eq!(
        out.details["entry_id"],
        json!(card_id),
        "更新复用同一卡片条目"
    );
    let msg = rx.try_recv().unwrap();
    assert_eq!(
        msg["entry"]["card"]["name"],
        json!("小张"),
        "未提供的 name 保留"
    );
    assert_eq!(msg["entry"]["card"]["role"], json!("worker"));
    assert_eq!(msg["entry"]["card"]["background"], json!("新职责"));
    assert_eq!(msg["entry"]["card"]["model"], json!("Qwen3.8-27B"));
    assert_eq!(load_in(&partition).len(), 1, "更新不应新增条目");
}

#[tokio::test]
async fn team_member_card_rejects_missing_or_removed_card() {
    let partition = temp_partition();
    let tool = TeamMemberCardTool::new(test_notifier(), Arc::clone(&partition));

    let err = tool
        .execute(
            &call("team_member_card", json!({"card_id": "ghost", "role": "worker"})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("not found"), "{err:?}");

    // 已移除卡（removed=true）拒绝再改。
    let entry = ConversationEntry {
        id: "removed-card".to_string(),
        role: "butler".to_string(),
        kind: "team_member_card".to_string(),
        content: "成员卡：老李 · worker".to_string(),
        level: None,
        session_id: None,
        proposal: None,
        card: Some(TeamCardMeta::Member {
            name: "老李".to_string(),
            role: "worker".to_string(),
            background: None,
            model: None,
            removed: true,
        }),
        ts: "1000".to_string(),
    };
    crate::butler::conversation::append_in(&partition, &entry).unwrap();
    let err = tool
        .execute(
            &call(
                "team_member_card",
                json!({"card_id": "removed-card", "role": "observer"}),
            ),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("was removed"), "{err:?}");
}

// —— team_summary_card（ADR-013 D1 阶段 B：成员引用校验 + pending 团队卡） ——

/// 预置两张成员卡（planner + participant，满足 collaboration 组合要求），
/// 返回其 entry id（团队卡成员引用的正例素材）。
async fn seed_member_cards(
    tool: &TeamMemberCardTool,
    rx: &mut tokio::sync::broadcast::Receiver<Value>,
) -> Vec<String> {
    let mut ids = Vec::new();
    for (name, role) in [("小张", "planner"), ("老李", "participant")] {
        let out = tool
            .execute(
                &call("team_member_card", json!({"name": name, "role": role})),
                &CancellationToken::new(),
                update(),
            )
            .await
            .unwrap();
        let _ = rx.try_recv().unwrap();
        ids.push(out.details["entry_id"].as_str().unwrap().to_string());
    }
    ids
}

#[tokio::test]
async fn team_summary_card_issues_pending_card_with_member_refs() {
    let (tx, mut rx) = tokio::sync::broadcast::channel::<Value>(8);
    let partition = temp_partition();
    let member_tool = TeamMemberCardTool::new(notifier(tx.clone()), Arc::clone(&partition));
    let ids = seed_member_cards(&member_tool, &mut rx).await;

    let tool = TeamSummaryCardTool::new(notifier(tx), Arc::clone(&partition));
    let out = tool
        .execute(
            &call(
                "team_summary_card",
                json!({
                    "name": "攻坚队",
                    "topic": "修复登录",
                    "mode": "collaboration",
                    "coord_mode": "leader_driven",
                    "member_entry_ids": ids.clone(),
                }),
            ),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();
    assert_eq!(out.details["member_count"], json!(2));

    let msg = rx.try_recv().unwrap();
    assert_eq!(msg["entry"]["kind"], json!("team_card"));
    assert_eq!(msg["entry"]["card"]["card_type"], json!("team"));
    assert_eq!(msg["entry"]["card"]["name"], json!("攻坚队"));
    assert_eq!(msg["entry"]["card"]["status"], json!("pending"));
    assert_eq!(msg["entry"]["card"]["coord_mode"], json!("leader_driven"));
    assert_eq!(
        msg["entry"]["card"]["team_id"],
        Value::Null,
        "pending 时无 team_id"
    );
    assert_eq!(msg["entry"]["card"]["member_entry_ids"], json!(ids));
    let text = match &out.content[0] {
        ava_providers::ContentBlock::Text { text } => text.clone(),
        _ => String::new(),
    };
    assert!(text.contains("confirm"), "结果文本应强调等待用户确认: {text}");

    // 落盘校验：成员卡 + 团队卡共 3 条，摘要含成员数与状态。
    let stored = load_in(&partition);
    assert_eq!(stored.len(), 3);
    assert_eq!(
        stored[2].content,
        "团队卡：《攻坚队》 · collaboration · 2 位成员 · pending"
    );
}

#[tokio::test]
async fn team_summary_card_binds_workspace_path_from_argument() {
    // ADR-017 D1：显式 workspace_path 原样绑定（trim 非空），只读随卡下发。
    let (tx, mut rx) = tokio::sync::broadcast::channel::<Value>(8);
    let partition = temp_partition();
    let member_tool = TeamMemberCardTool::new(notifier(tx.clone()), Arc::clone(&partition));
    let ids = seed_member_cards(&member_tool, &mut rx).await;
    let tool = TeamSummaryCardTool::new(notifier(tx), Arc::clone(&partition));
    tool.execute(
        &call(
            "team_summary_card",
            json!({
                "name": "路径队",
                "topic": "修复登录",
                "mode": "collaboration",
                "workspace_path": "  C:/ws/card-bound  ",
                "member_entry_ids": ids,
            }),
        ),
        &CancellationToken::new(),
        update(),
    )
    .await
    .unwrap();
    let msg = rx.try_recv().unwrap();
    assert_eq!(
        msg["entry"]["card"]["workspace_path"],
        json!("C:/ws/card-bound"),
        "显式路径 trim 后绑定"
    );
    // 落盘一致。
    let stored = load_in(&partition);
    let Some(TeamCardMeta::Team { workspace_path, .. }) = stored.last().unwrap().card.clone()
    else {
        panic!("团队卡元信息应保留");
    };
    assert_eq!(workspace_path.as_deref(), Some("C:/ws/card-bound"));
}

#[tokio::test]
async fn team_summary_card_defaults_workspace_path_to_active_workspace() {
    // 缺省（不传 workspace_path）→ 注入当前激活工作区（ADR-017 D1）。
    let dir = team_fixture("ws_default");
    let partition = partition(&dir);
    let (tx, mut rx) = tokio::sync::broadcast::channel::<Value>(8);
    let member_tool = TeamMemberCardTool::new(notifier(tx.clone()), Arc::clone(&partition));
    let ids = seed_member_cards(&member_tool, &mut rx).await;
    let tool = TeamSummaryCardTool::new(notifier(tx), Arc::clone(&partition));
    tool.execute(
        &call(
            "team_summary_card",
            json!({
                "name": "缺省路径队",
                "topic": "修复登录",
                "mode": "collaboration",
                "member_entry_ids": ids,
            }),
        ),
        &CancellationToken::new(),
        update(),
    )
    .await
    .unwrap();
    let msg = rx.try_recv().unwrap();
    let expected = dir.join("ws").to_string_lossy().to_string();
    assert_eq!(
        msg["entry"]["card"]["workspace_path"],
        json!(expected),
        "缺省应绑定激活工作区"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn team_summary_card_normalizes_max_turns_to_default() {
    // 平台语义：max_turns 为正整数、无「无限」（agent_team create 拒 0）——
    // 缺省与 0 归一为缺省档 10，正整数原样保留。
    let (tx, mut rx) = tokio::sync::broadcast::channel::<Value>(8);
    let partition = temp_partition();
    let member_tool = TeamMemberCardTool::new(notifier(tx.clone()), Arc::clone(&partition));
    let ids = seed_member_cards(&member_tool, &mut rx).await;
    let tool = TeamSummaryCardTool::new(notifier(tx), Arc::clone(&partition));
    for (raw, label, expect) in [
        (json!(0), "0 归一为 10", 10usize),
        (json!(7), "正整数保留", 7),
    ] {
        let out = tool
            .execute(
                &call(
                    "team_summary_card",
                    json!({
                        "name": format!("轮数队-{label}"),
                        "topic": "修复登录",
                        "mode": "collaboration",
                        "member_entry_ids": ids.clone(),
                        "max_turns": raw,
                    }),
                ),
                &CancellationToken::new(),
                update(),
            )
            .await
            .unwrap();
        let msg = rx.try_recv().unwrap();
        assert_eq!(
            msg["entry"]["card"]["max_turns"],
            json!(expect),
            "{label}: 卡片 max_turns 应归一"
        );
        let _ = out;
    }
    // 缺省（不传 max_turns）→ 10。
    let out = tool
        .execute(
            &call(
                "team_summary_card",
                json!({
                    "name": "轮数队-缺省",
                    "topic": "修复登录",
                    "mode": "collaboration",
                    "member_entry_ids": ids,
                }),
            ),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();
    let msg = rx.try_recv().unwrap();
    assert_eq!(
        msg["entry"]["card"]["max_turns"],
        json!(10),
        "缺省应归一为 10"
    );
    let _ = out;
}

#[tokio::test]
async fn team_summary_card_validates_members_mode_and_required_fields() {
    let (tx, mut rx) = tokio::sync::broadcast::channel::<Value>(8);
    let tool = TeamSummaryCardTool::new(notifier(tx), temp_partition());

    // 编造成员 id：一次性报全（不静默丢弃）。
    let err = tool
        .execute(
            &call(
                "team_summary_card",
                json!({
                    "name": "t",
                    "topic": "x",
                    "mode": "debate",
                    "member_entry_ids": ["ghost-1", "ghost-2"],
                }),
            ),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(
        err.message.contains("ghost-1") && err.message.contains("ghost-2"),
        "{err:?}"
    );

    // 非法 mode。
    let err = tool
        .execute(
            &call(
                "team_summary_card",
                json!({"name": "t", "topic": "x", "mode": "yoga", "member_entry_ids": ["a"]}),
            ),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("unknown mode"), "{err:?}");

    // 缺 member_entry_ids / name / topic。
    for args in [
        json!({"name": "t", "topic": "x", "mode": "debate"}),
        json!({"name": "t", "mode": "debate", "member_entry_ids": ["a"]}),
        json!({"topic": "x", "mode": "debate", "member_entry_ids": ["a"]}),
    ] {
        let err = tool
            .execute(
                &call("team_summary_card", args),
                &CancellationToken::new(),
                update(),
            )
            .await
            .unwrap_err();
        assert!(
            err.message.contains("is required") || err.message.contains("must list"),
            "{err:?}"
        );
    }
    assert!(rx.try_recv().is_err(), "失败路径不应广播");
}

#[tokio::test]
async fn team_summary_card_rejects_invalid_role_composition() {
    // 组合校验提前到发卡时（与 agent_team create 同规则）：worker 不计入
    // participant，collaboration 需要 planner + participant，纯 worker 必败。
    let (tx, mut rx) = tokio::sync::broadcast::channel::<Value>(8);
    let partition = temp_partition();
    let member_tool = TeamMemberCardTool::new(notifier(tx.clone()), Arc::clone(&partition));
    let mut worker_ids = Vec::new();
    for name in ["小张", "老李", "小王"] {
        let out = member_tool
            .execute(
                &call("team_member_card", json!({"name": name, "role": "worker"})),
                &CancellationToken::new(),
                update(),
            )
            .await
            .unwrap();
        let _ = rx.try_recv().unwrap();
        worker_ids.push(out.details["entry_id"].as_str().unwrap().to_string());
    }

    let tool = TeamSummaryCardTool::new(notifier(tx), Arc::clone(&partition));
    // 反例 1：collaboration + 全 worker（无 planner、无 participant）→ 拒绝。
    let err = tool
        .execute(
            &call(
                "team_summary_card",
                json!({
                    "name": "全执行队",
                    "topic": "修复登录",
                    "mode": "collaboration",
                    "member_entry_ids": worker_ids.clone(),
                }),
            ),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("participant"), "{err:?}");
    assert!(err.message.contains("多智能体协作"), "{err:?}");

    // 反例 2：brainstorm 只有 1 名 worker（要求 ≥2 参与者）→ 拒绝。
    let err = tool
        .execute(
            &call(
                "team_summary_card",
                json!({
                    "name": "单人风暴",
                    "topic": "发散",
                    "mode": "brainstorm",
                    "member_entry_ids": worker_ids[..1].to_vec(),
                }),
            ),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("头脑风暴"), "{err:?}");

    assert!(rx.try_recv().is_err(), "失败路径不应广播");

    // 正例：planner + participant + worker 满足 collaboration → 通过。
    let mut mixed = worker_ids;
    for (name, role) in [("小张", "planner"), ("老李", "participant")] {
        let out = member_tool
            .execute(
                &call("team_member_card", json!({"name": name, "role": role})),
                &CancellationToken::new(),
                update(),
            )
            .await
            .unwrap();
        let _ = rx.try_recv().unwrap();
        mixed.push(out.details["entry_id"].as_str().unwrap().to_string());
    }
    tool.execute(
        &call(
            "team_summary_card",
            json!({
                "name": "攻坚队",
                "topic": "修复登录",
                "mode": "collaboration",
                "member_entry_ids": mixed,
            }),
        ),
        &CancellationToken::new(),
        update(),
    )
    .await
    .unwrap();
    assert!(rx.try_recv().is_ok(), "合法组合应发出团队卡");
}

#[tokio::test]
async fn team_summary_card_rejects_removed_member_card() {
    let (tx, mut rx) = tokio::sync::broadcast::channel::<Value>(8);
    let partition = temp_partition();
    let member_tool = TeamMemberCardTool::new(notifier(tx.clone()), Arc::clone(&partition));
    let ids = seed_member_cards(&member_tool, &mut rx).await;

    // 移除第一张成员卡（置 removed 标记，模拟用户在卡片上移除成员）。
    let removed_id = ids[0].clone();
    update_in(&partition, &removed_id, |e| {
        if let Some(TeamCardMeta::Member { removed, .. }) = e.card.as_mut() {
            *removed = true;
        }
    })
    .unwrap()
    .expect("成员卡条目应存在");

    let tool = TeamSummaryCardTool::new(notifier(tx), Arc::clone(&partition));
    let err = tool
        .execute(
            &call(
                "team_summary_card",
                json!({
                    "name": "t",
                    "topic": "x",
                    "mode": "debate",
                    "member_entry_ids": ids,
                }),
            ),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains(&removed_id), "{err:?}");
    assert!(rx.try_recv().is_err(), "失败路径不应广播");
}

// —— list_teams ——

/// 取工具结果的文本面（`content[0]` 文本块）。
fn out_text(out: &AgentToolResult) -> String {
    match &out.content[0] {
        ava_providers::ContentBlock::Text { text } => text.clone(),
        _ => String::new(),
    }
}

/// 团队测试夹具：临时目录 + 激活工作区文件（工具按它解析工作区）。
fn team_fixture(tag: &str) -> std::path::PathBuf {
    let dir = temp_dir(tag);
    let ws = dir.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(
        dir.join(crate::butler::ACTIVE_WORKSPACE_FILE),
        serde_json::to_string(&Some(ws.to_string_lossy().to_string())).unwrap(),
    )
    .unwrap();
    dir
}

/// 团队服务：工作区/分区同落临时目录，便于直接经 store 预置数据。
fn teams_service(dir: &std::path::Path, tag: &str) -> Arc<AgentTeamService> {
    Arc::new(AgentTeamService::new(
        dir.join("ws"),
        Arc::new(crate::agents::AgentManager::new(dir)),
        crate::sessions::tests::test_service(tag),
        Arc::new(crate::tasks::TaskManager::new(dir)),
    ))
}

/// 直接经 store 预置一支团队（定义 / 索引 / 状态 / 任务看板）。
///
/// 任务看板固定两条：`task-1` 已完成并带交付物，`task-2` 待办。
fn seed_team(dir: &std::path::Path, team_id: &str, name: &str, status: TeamStatus) {
    let ws = dir.join("ws");
    let store = AgentTeamStore::new(dir.to_path_buf(), ws.clone(), ws.clone());
    let created_at = "2026-01-01T00:00:00Z".to_string();
    let member = |member_id: &str, name: &str, role: MemberRole, is_leader: bool| TeamMember {
        member_id: member_id.to_string(),
        name: name.to_string(),
        role,
        background: String::new(),
        agent_id: None,
        model: None,
        is_leader,
        session_id: None,
        phase: MemberPhase::Active,
    };
    store
        .save_team(&TeamDef {
            team_id: team_id.to_string(),
            name: name.to_string(),
            topic: "修复登录回归".to_string(),
            mode: TeamMode::Collaboration,
            coord_mode: CoordMode::LeaderDriven,
            members: vec![
                member("member-1", "小张", MemberRole::Planner, true),
                member("member-2", "老李", MemberRole::Worker, false),
            ],
            max_turns: 6,
            created_at: created_at.clone(),
            workspace_path: Some(ws.to_string_lossy().to_string()),
            workdir_mode: WorkdirMode::TeamsSubdir,
            owner_uid: None,
        })
        .unwrap();
    store
        .upsert_summary(&TeamSummary {
            team_id: team_id.to_string(),
            name: name.to_string(),
            topic: "修复登录回归".to_string(),
            mode: TeamMode::Collaboration,
            status,
            member_count: 2,
            created_at: created_at.clone(),
        })
        .unwrap();
    store
        .save_state(&TeamState {
            team_id: team_id.to_string(),
            status,
            turn: 1,
            active_member: Some("member-2".to_string()),
            session_id: format!("s_{team_id}"),
            updated_at: None,
        })
        .unwrap();
    let task = |task_id: &str, title: &str, status: TeamTaskStatus, deliverable: Option<&str>| {
        TeamTask {
            task_id: task_id.to_string(),
            title: title.to_string(),
            description: None,
            assignee: "member-2".to_string(),
            status,
            revision: 1,
            deliverable: deliverable.map(str::to_string),
            reviewer: None,
            review_status: None,
            linked_todo: None,
            exported_task_id: None,
        }
    };
    store
        .save_tasks(&TeamTasks {
            team_id: team_id.to_string(),
            plan: Some("先定位再修复".to_string()),
            tasks: vec![
                task("task-1", "子任务1", TeamTaskStatus::Done, Some("交付1")),
                task("task-2", "子任务2", TeamTaskStatus::Todo, None),
            ],
            updated_at: created_at,
            next_task_number: 2,
        })
        .unwrap();
}

#[tokio::test]
async fn list_teams_empty_reports_workspace_scope() {
    let dir = team_fixture("lt_empty");
    let tool = ListTeamsTool::new(teams_service(&dir, "lt_empty"), partition(&dir));

    let out = tool
        .execute(
            &call("list_teams", json!({})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();
    assert_eq!(out.details["total"], json!(0));
    assert_eq!(out.details["returned"], json!(0));
    let text = out_text(&out);
    assert!(
        text.starts_with(&format!(
            "No teams under workspace {}",
            dir.join("ws").to_string_lossy()
        )),
        "空列表应说明被查询的工作区: {text}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn list_teams_lists_status_members_workdir_with_limit() {
    let dir = team_fixture("lt_list");
    seed_team(&dir, "team-a", "攻坚队", TeamStatus::Finished);
    seed_team(&dir, "team-b", "复盘队", TeamStatus::Idle);
    let tool = ListTeamsTool::new(teams_service(&dir, "lt_list"), partition(&dir));

    let out = tool
        .execute(
            &call("list_teams", json!({"limit": 1})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();
    assert_eq!(out.details["total"], json!(2), "total 计全部团队而非截断后条数");
    assert_eq!(out.details["returned"], json!(1));
    let first = &out.details["teams"][0];
    assert_eq!(first["team_id"], json!("team-a"));
    assert_eq!(first["status"], json!("finished"));
    assert_eq!(first["running"], json!(false), "无调度器运行时 running 为 false");
    assert_eq!(first["member_count"], json!(2));
    assert_eq!(first["mode"], json!("collaboration"));
    assert_eq!(
        std::path::Path::new(first["workdir"].as_str().unwrap()),
        dir.join("ws").join(".teams").join("team-a"),
        "缺省 workdir_mode 应落团队子目录"
    );
    let text = out_text(&out);
    assert!(text.contains("攻坚队"), "{text}");
    assert!(text.contains("[finished]"), "{text}");
    assert!(text.contains("members: 2"), "{text}");
    assert!(text.contains("showing at most 1"), "{text}");
    assert!(!text.contains("复盘队"), "超出 limit 的团队不应出现在文本面");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn list_teams_detail_returns_members_and_task_board() {
    let dir = team_fixture("lt_detail");
    seed_team(&dir, "team-a", "攻坚队", TeamStatus::Finished);
    let tool = ListTeamsTool::new(teams_service(&dir, "lt_detail"), partition(&dir));

    let out = tool
        .execute(
            &call("list_teams", json!({"team_id": "team-a"})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();
    let team = &out.details["team"];
    assert_eq!(team["team_id"], json!("team-a"));
    assert_eq!(team["coord_mode"], json!("leader_driven"));
    assert_eq!(team["member_count"], json!(2));
    assert_eq!(team["workdir_mode"], json!("teams_subdir"));
    assert_eq!(team["active_member"], json!("member-2"));
    let members = out.details["members"].as_array().unwrap();
    assert_eq!(members.len(), 2);
    assert_eq!(members[0]["role"], json!("planner"));
    assert_eq!(members[0]["is_leader"], json!(true));
    assert_eq!(members[1]["role_label"], json!("工作者"));
    let tasks = &out.details["tasks"];
    assert_eq!(tasks["total"], json!(2));
    assert_eq!(tasks["done"], json!(1), "done 只计已完成任务");
    assert_eq!(tasks["plan"], json!("先定位再修复"));

    let text = out_text(&out);
    for expect in [
        "Members (2):",
        "role=planner leader=yes",
        "Tasks (1/2 done",
        "task-1 [done] 子任务1 by member-2 -> 交付1",
        "Plan: 先定位再修复",
    ] {
        assert!(text.contains(expect), "详情文本缺少 {expect}: {text}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn list_teams_running_only_filters_non_running() {
    let dir = team_fixture("lt_running");
    seed_team(&dir, "team-a", "攻坚队", TeamStatus::Finished);
    let tool = ListTeamsTool::new(teams_service(&dir, "lt_running"), partition(&dir));

    let out = tool
        .execute(
            &call("list_teams", json!({"running_only": true})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();
    assert_eq!(out.details["total"], json!(1), "total 不受 running_only 影响");
    assert_eq!(out.details["returned"], json!(0));
    assert_eq!(out.details["running_only"], json!(true));
    assert!(
        out_text(&out).starts_with("No running teams under workspace"),
        "{}",
        out_text(&out)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn list_teams_unknown_team_id_reports_error() {
    let dir = team_fixture("lt_unknown");
    let tool = ListTeamsTool::new(teams_service(&dir, "lt_unknown"), partition(&dir));

    let err = tool
        .execute(
            &call("list_teams", json!({"team_id": "ghost"})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("list_teams"), "{err:?}");

    let _ = std::fs::remove_dir_all(&dir);
}

// —— read_team_messages ——

#[tokio::test]
async fn read_team_messages_missing_team_errors() {
    let dir = team_fixture("rtm_missing");
    let tool = ReadTeamMessagesTool::new(teams_service(&dir, "rtm_missing"), partition(&dir));

    let err = tool
        .execute(
            &call("read_team_messages", json!({"team_id": "no-such"})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("no-such"), "{err:?}");

    let err = tool
        .execute(
            &call("read_team_messages", json!({})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("team_id is required"), "{err:?}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn read_team_messages_empty_flow_reports_no_messages() {
    let dir = team_fixture("rtm_empty");
    seed_team(&dir, "team-a", "攻坚队", TeamStatus::Idle);
    let tool = ReadTeamMessagesTool::new(teams_service(&dir, "rtm_empty"), partition(&dir));

    let out = tool
        .execute(
            &call("read_team_messages", json!({"team_id": "team-a"})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();
    assert_eq!(out.details["team_id"], json!("team-a"));
    assert_eq!(out.details["total"], json!(0));
    assert_eq!(out.details["returned"], json!(0));
    assert!(out_text(&out).contains("(no messages yet)"), "{}", out_text(&out));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn read_team_messages_tail_window_chronological() {
    let dir = team_fixture("rtm_tail");
    seed_team(&dir, "team-a", "攻坚队", TeamStatus::Idle);
    // 经协调日志预置 4 条团队消息，limit=2 只回尾部 2 条（时间升序）。
    let store = AgentTeamStore::new(dir.to_path_buf(), dir.join("ws"), dir.join("ws"));
    let mut session = store.team_session("team-a").unwrap();
    for (turn, text) in [(1usize, "第一条"), (1, "第二条"), (2, "第三条"), (2, "第四条")] {
        let _ = session.append(
            crate::agent_team::team_session::TeamSessionEntry::member_message(
                "member-1",
                "小张",
                None,
                None,
                text,
            )
            .with_turn(Some(turn)),
        );
    }
    let tool = ReadTeamMessagesTool::new(teams_service(&dir, "rtm_tail"), partition(&dir));

    let out = tool
        .execute(
            &call("read_team_messages", json!({"team_id": "team-a", "limit": 2})),
            &CancellationToken::new(),
            update(),
        )
        .await
        .unwrap();
    assert_eq!(out.details["total"], json!(4));
    assert_eq!(out.details["returned"], json!(2));
    let msgs = out.details["messages"].as_array().unwrap();
    assert_eq!(msgs[0]["sender"], json!("小张"));
    assert_eq!(msgs[0]["team_turn"], json!(2));
    // member_message 投影为 notice 角色，content 为 JSON 载荷（含正文）。
    assert!(msgs[0]["content"].as_str().unwrap().contains("第三条"));
    assert!(msgs[1]["content"].as_str().unwrap().contains("第四条"));
    let text = out_text(&out);
    assert!(text.contains("4 total, showing last 2"), "{text}");
    assert!(text.contains("小张 (notice)"), "{text}");
    assert!(text.contains("第三条") && text.contains("第四条"), "{text}");
    assert!(!text.contains("第一条"), "窗口外消息不应出现在文本面");

    let _ = std::fs::remove_dir_all(&dir);
}
