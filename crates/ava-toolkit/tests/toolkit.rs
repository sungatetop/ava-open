//! ava-toolkit 集成测试：验证工具在 Workspace 边界内的行为。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure};
use ava_providers::ToolCall;
use ava_toolkit::{builtin_tools, Workspace};
use serde_json::json;
use tokio_util::sync::CancellationToken;

fn tmpdir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_tk_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 原生工具直接执行（无取消、无进度消费）。
async fn run_native(
    tool: &dyn AgentTool,
    arguments: serde_json::Value,
) -> Result<AgentToolResult, ToolFailure> {
    let name = tool.definition().name;
    let call = ToolCall { id: "test".into(), name, arguments };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {})).await
}

#[tokio::test]
async fn todo_write_persists_to_injected_session_store() {
    // 会话级注入路径（数据目录 todos/<sessionId>.json 语义）由宿主构造时指定。
    let dir = tmpdir("todo_store");
    let store = dir.join("projects").join("fp").join("todos").join("sess-1.json");
    let todo = ava_toolkit::native_todo_tool(store.clone(), None);

    run_native(todo.as_ref(), json!({
        "todos": [{ "content": "a", "activeForm": "Do a", "status": "in_progress" }]
    }))
    .await
    .unwrap();

    assert!(store.exists(), "todo 清单应落盘到注入的会话级路径");
    let raw = std::fs::read_to_string(&store).unwrap();
    assert!(raw.contains("Do a"));
}

#[tokio::test]
async fn read_write_roundtrip_within_workspace() {
    let ws = Arc::new(Workspace::new(tmpdir("rw")));
    let tools = ava_toolkit::native_core_tools(ws, None);
    let write = tools.iter().find(|t| t.definition().name == "WriteFile").unwrap();
    let read = tools.iter().find(|t| t.definition().name == "ReadFile").unwrap();

    let res = run_native(write.as_ref(), json!({ "path": "a/b.txt", "content": "hello\nworld" }))
        .await
        .unwrap();
    assert_eq!(res.details["written"], json!(true));
    // 写工具 details 附带 diff（T1 收益）。
    assert_eq!(res.details["diff"]["after"], json!("hello\nworld"));

    let res = run_native(read.as_ref(), json!({ "path": "a/b.txt" })).await.unwrap();
    assert_eq!(res.details["total_lines"], json!(2));
    assert!(res.details["content"].as_str().unwrap().contains("hello"));
}

#[tokio::test]
async fn write_escapes_workspace_is_rejected() {
    // 读取类工具经 resolve_any 无边界化（工作区外附件可达），写类工具
    // 保留工作区边界：逃逸路径必须拒绝。
    // 拒绝必须走 Err（而非 Ok({error})）：只有 Err 才会在 harness 标记 is_error，
    // 否则 UI 把失败步骤渲染成成功、模型也拿不到错误标记（C-5）。
    let ws = Arc::new(Workspace::new(tmpdir("esc")));
    let tools = ava_toolkit::native_core_tools(ws, None);
    let write = tools.iter().find(|t| t.definition().name == "WriteFile").unwrap();
    let err = run_native(write.as_ref(), json!({ "path": "../secret.txt", "content": "x" }))
        .await
        .unwrap_err();
    assert!(err.message.contains("escapes"));
}

#[tokio::test]
async fn grep_finds_matches() {
    let dir = tmpdir("grep");
    std::fs::write(dir.join("main.rs"), "fn main() {}\n// todo: fix\n").unwrap();
    let ws = Arc::new(Workspace::new(&dir));
    let tools = ava_toolkit::native_search_tools(ws);
    let grep = tools.iter().find(|t| t.definition().name == "Grep").unwrap();
    let res = run_native(grep.as_ref(), json!({ "pattern": "todo" })).await.unwrap();
    assert_eq!(res.details["count"], json!(1));
}

/// 取消检查点（T2 收益）：预先取消的 Grep 立即返回部分结果 + cancelled 标记。
#[tokio::test]
async fn grep_cancelled_returns_partial_result() {
    let dir = tmpdir("grep_cancel");
    std::fs::write(dir.join("main.rs"), "fn main() {}\n").unwrap();
    let ws = Arc::new(Workspace::new(&dir));
    let tools = ava_toolkit::native_search_tools(ws);
    let grep = tools.iter().find(|t| t.definition().name == "Grep").unwrap();

    let cancel = CancellationToken::new();
    cancel.cancel();
    let call = ToolCall { id: "t".into(), name: "Grep".into(), arguments: json!({ "pattern": "main" }) };
    let res = grep.execute(&call, &cancel, Arc::new(|_| {})).await.unwrap();
    assert_eq!(res.details["cancelled"], json!(true));
}

#[tokio::test]
async fn write_is_high_risk_requires_approval() {
    let ws = Arc::new(Workspace::new(tmpdir("risk")));
    let tools = ava_toolkit::native_core_tools(ws, None);
    let write = tools.iter().find(|t| t.definition().name == "WriteFile").unwrap();
    assert_eq!(write.metadata().risk_level, "write");
    assert!(write.metadata().requires_approval);

    let read = tools.iter().find(|t| t.definition().name == "ReadFile").unwrap();
    assert_eq!(read.metadata().risk_level, "low");
    assert!(!read.metadata().requires_approval);
}

/// 原生四件套中的 shell 工具（按平台命名）。
fn shell_of(tools: &[Arc<dyn AgentTool>]) -> Arc<dyn AgentTool> {
    tools
        .iter()
        .find(|t| t.definition().name == "PowerShell" || t.definition().name == "Bash")
        .unwrap()
        .clone()
}

#[tokio::test]
async fn foreground_large_output_completes_without_spurious_timeout() {
    // 回归：旧实现先 wait 后读，输出超过管道缓冲（Windows ~4-64KB）的子进程会
    // 写阻塞、永不退出，被误判为超时。读与等并发后应正常收尾。
    let ws = Arc::new(Workspace::new(tmpdir("bigout")));
    let shell = shell_of(&ava_toolkit::native_core_tools(ws, None));

    let cmd = if cfg!(windows) {
        "Write-Output ([string]::new('x', 200000)); Write-Output big-out-done"
    } else {
        "yes 'xxxxx' | head -n 50000; echo big-out-done"
    };
    let res = run_native(shell.as_ref(), json!({ "command": cmd, "timeout_seconds": 60 }))
        .await
        .unwrap();
    assert_eq!(res.details["timed_out"], json!(false), "大输出不应假超时");
    assert_eq!(res.details["exit_code"], json!(0));
    assert!(res.details["output"].as_str().unwrap().contains("big-out-done"));
}

#[tokio::test]
async fn foreground_timeout_promotes_to_background() {
    // 超时应把前台命令提升为后台任务（进程不中断），返回 task_id 而非杀进程。
    let ws = Arc::new(Workspace::new(tmpdir("fgtime")));
    let shell = shell_of(&ava_toolkit::native_core_tools(ws, None));

    let cmd = if cfg!(windows) { "Start-Sleep 30" } else { "sleep 30" };
    let res = run_native(shell.as_ref(), json!({ "command": cmd, "timeout_seconds": 2 }))
        .await
        .unwrap();
    assert_eq!(res.details["timed_out"], json!(true));
    assert_eq!(res.details["background"], json!(true));
    // 提升为后台任务后应返回 task_id（bash-N），且该任务仍在后台运行（可经 BackgroundShell 查询）。
    let task_id = res.details["task_id"].as_str().expect("promoted task_id").to_string();
    let bg_tools = builtin_tools(
        Arc::new(Workspace::new(tmpdir("fgtime_bg"))),
        ava_toolkit::jobs::SessionId::new("default"),
    );
    let bg = bg_tools
        .iter()
        .find(|t| t.definition().name == "BackgroundShell")
        .unwrap();
    let listed = run_native(bg.as_ref(), json!({ "action": "list" })).await.unwrap();
    let jobs = listed.details["jobs"].as_array().expect("jobs array");
    assert!(
        jobs.iter().any(|s| s["task_id"] == json!(task_id)),
        "promoted task {task_id} should be findable via BackgroundShell list"
    );
    // 清理：杀掉被提升的后台任务，避免测试残留进程。
    let _ = run_native(bg.as_ref(), json!({ "action": "kill", "task_id": task_id })).await;
}

#[tokio::test]
async fn shell_cancel_kills_process_and_returns_partial_output() {
    // T1 收益：协作式取消应终止进程树并返回部分输出。
    let ws = Arc::new(Workspace::new(tmpdir("cancel")));
    let shell = shell_of(&ava_toolkit::native_core_tools(ws, None));

    let cancel = CancellationToken::new();
    let cmd = if cfg!(windows) {
        "Write-Output cancel-start; Start-Sleep 30"
    } else {
        "echo cancel-start; sleep 30"
    };
    let call = ToolCall {
        id: "test".into(),
        name: shell.definition().name,
        arguments: json!({ "command": cmd, "timeout_seconds": 60 }),
    };
    let cancel_token = cancel.clone();
    let task = tokio::spawn(async move {
        shell.execute(&call, &cancel_token, Arc::new(|_| {})).await.unwrap()
    });
    // 等命令启动并产出首个输出（100ms 轮询粒度）后取消。
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    cancel.cancel();
    let details = task.await.unwrap().details;
    assert_eq!(details["cancelled"], json!(true), "details: {details}");
    assert!(details["output"].as_str().unwrap().contains("cancel-start"));
}
