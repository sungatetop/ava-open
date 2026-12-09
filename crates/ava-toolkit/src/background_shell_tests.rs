//! `background_shell` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::sync::Arc;

use ava_harness::tool::AgentTool;
use ava_providers::ToolCall;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::BackgroundShell;
use crate::background::{BackgroundManager, SpawnSpec};
use crate::jobs::{JobKind, JobSpec, SessionId};

fn owner() -> SessionId {
    SessionId::new("bgs-tests")
}

fn shell_for(mgr: &Arc<BackgroundManager>, owner: SessionId) -> BackgroundShell {
    BackgroundShell::new(Arc::clone(mgr), owner)
}

fn spawn_spec(command: &str) -> SpawnSpec {
    if cfg!(windows) {
        SpawnSpec {
            program: "cmd.exe".into(),
            args: vec!["/C".into(), command.into()],
            cwd: std::env::temp_dir(),
            env: Vec::new(),
            display: command.into(),
        }
    } else {
        SpawnSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), command.into()],
            cwd: std::env::temp_dir(),
            env: Vec::new(),
            display: command.into(),
        }
    }
}

/// 长驻命令：Windows 用 ping 充当 sleep（timeout 需 stdin）。
/// ping 走绝对路径（System32 可能不在测试进程 PATH 里）。
fn long_sleep() -> SpawnSpec {
    spawn_spec(if cfg!(windows) { r"%SystemRoot%\System32\ping.exe -n 31 127.0.0.1 > nul" } else { "sleep 30" })
}

fn start_job(mgr: &Arc<BackgroundManager>, label: &str, spec: SpawnSpec) -> crate::jobs::JobId {
    mgr.start_job(JobSpec { kind: JobKind::Bash, label: label.into(), owner: owner() }, spec).unwrap()
}

async fn run(shell: &dyn AgentTool, arguments: Value) -> Value {
    let call = ToolCall { id: "t".into(), name: shell.definition().name, arguments };
    let cancel = CancellationToken::new();
    shell.execute(&call, &cancel, Arc::new(|_| {})).await.unwrap().details
}

#[tokio::test]
async fn wait_collects_final_state_and_output_reads_managed_cursor() {
    let mgr = BackgroundManager::new();
    let shell = shell_for(&mgr, owner());
    let id = start_job(&mgr, "echo", spawn_spec("echo bgs-hello"));
    let task = id.to_string();

    // wait：任务收尾 → 终态 + 退出码 + 本次等待期未消费的输出（消费式，对齐 dsh）。
    let waited = run(&shell, json!({ "action": "wait", "task_id": task, "timeout_seconds": 10 })).await;
    assert_eq!(waited["status"], json!("completed"), "waited: {waited}");
    assert_eq!(waited["exit_code"], json!(0));
    assert!(waited["output"].as_str().unwrap().contains("bgs-hello"), "waited: {waited}");

    // output：消费游标已被 wait 前移 → 增量为空（dsh "job_output continues exactly"）。
    let out = run(&shell, json!({ "action": "output", "task_id": task })).await;
    assert_eq!(out["task_id"], json!(task));
    assert_eq!(out["status"], json!("completed"));
    assert_eq!(out["output"], json!(""), "no duplicate output: {out}");

    // 观察式偏移读（readAt）不受消费游标影响：settle 后保留的输出仍可回看。
    let at0 = run(&shell, json!({ "action": "output", "task_id": task, "offset": 0 })).await;
    assert!(at0["output"].as_str().unwrap().contains("bgs-hello"), "at0: {at0}");
}

#[tokio::test]
async fn wait_timeout_returns_timeout_status_not_error() {
    let mgr = BackgroundManager::new();
    let shell = shell_for(&mgr, owner());
    let id = start_job(&mgr, "sleep", long_sleep());
    let waited =
        run(&shell, json!({ "action": "wait", "task_id": id.to_string(), "timeout_seconds": 1 }))
            .await;
    assert_eq!(waited["status"], json!("timeout"), "waited: {waited}");
    // 清理。
    let _ = run(&shell, json!({ "action": "kill", "task_id": id.to_string() })).await;
}

#[tokio::test]
async fn kill_requests_stop_and_settles_killed() {
    let mgr = BackgroundManager::new();
    let shell = shell_for(&mgr, owner());
    let id = start_job(&mgr, "sleep", long_sleep());
    let task = id.to_string();
    let killed =
        run(&shell, json!({ "action": "kill", "task_id": task, "reason": "bgs test" })).await;
    assert_eq!(killed["killed"], json!(true), "killed: {killed}");
    let waited = run(&shell, json!({ "action": "wait", "task_id": task, "timeout_seconds": 10 })).await;
    assert_eq!(waited["status"], json!("killed"), "waited: {waited}");
}

#[tokio::test]
async fn list_and_access_are_owner_scoped() {
    let mgr = BackgroundManager::new();
    let shell = shell_for(&mgr, owner());
    let id = start_job(&mgr, "sleep", long_sleep());
    let task = id.to_string();

    let listed = run(&shell, json!({ "action": "list" })).await;
    let jobs = listed["jobs"].as_array().unwrap();
    assert!(jobs.iter().any(|j| j["task_id"] == json!(task)), "listed: {listed}");

    // 其他会话：list 不可见，output 越权报错。
    let other = shell_for(&mgr, SessionId::new("other-session"));
    let other_list = run(&other, json!({ "action": "list" })).await;
    assert_eq!(other_list["jobs"].as_array().unwrap().len(), 0);
    let call = ToolCall {
        id: "t".into(),
        name: other.definition().name,
        arguments: json!({ "action": "output", "task_id": task }),
    };
    let res = other.execute(&call, &CancellationToken::new(), Arc::new(|_| {})).await;
    assert!(res.is_err(), "cross-owner output must fail");

    let _ = run(&shell, json!({ "action": "kill", "task_id": task })).await;
}

#[tokio::test]
async fn invalid_task_id_is_rejected() {
    let mgr = BackgroundManager::new();
    let shell = shell_for(&mgr, owner());
    let call = ToolCall {
        id: "t".into(),
        name: shell.definition().name,
        arguments: json!({ "action": "output", "task_id": "not-a-job" }),
    };
    let res = shell.execute(&call, &CancellationToken::new(), Arc::new(|_| {})).await;
    assert!(res.is_err());
}
