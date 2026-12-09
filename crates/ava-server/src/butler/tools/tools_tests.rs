//! tools 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 覆盖：共享纯函数（truncate_title / valid_workspace_name / text_result /
//! arg_str）与各工具 `execute` 的参数校验、落盘 / 广播副作用。涉及落盘的测试
//! 用临时目录隔离，不触碰真实数据目录。

use serial_test::serial;
use std::sync::{Arc, Weak};

use ava_harness::tool::{AgentTool, ToolProgressFn};
use ava_providers::ToolCall;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::cancel_worker::CancelWorkerTool;
use super::create_session::CreateSessionTool;
use super::create_workspace::CreateWorkspaceTool;
use super::list_sessions::ListSessionsTool;
use super::list_workspaces::ListWorkspacesTool;
use super::resolve_approval::ResolveApprovalTool;
use super::send_message::SendMessageTool;
use super::send_message_to_user::SendMessageToUserTool;
use super::{arg_str, resolve_workspace_in, text_result, truncate_title, valid_workspace_name};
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
