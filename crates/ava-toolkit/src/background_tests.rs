//! `background` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::sync::Arc;
use std::time::Duration;

use super::{BackgroundManager, SpawnSpec};
use crate::jobs::{
    JobError, JobId, JobKind, JobRegistry, JobSpec, JobStatus, KillOrigin, KillResult, SessionId,
};

fn owner() -> SessionId {
    SessionId::new("bg-tests")
}

fn spec(command: &str) -> SpawnSpec {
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

fn job(label: &str) -> JobSpec {
    JobSpec { kind: JobKind::Bash, label: label.into(), owner: owner() }
}

/// 等待任务结算（有界），返回终态投影。
async fn wait_terminal(
    mgr: &BackgroundManager,
    id: JobId,
) -> crate::jobs::JobView {
    let view = mgr.registry().wait(&id, &owner(), Duration::from_secs(20)).await.unwrap();
    assert!(view.status.is_terminal(), "job should settle: {view:?}");
    view
}

#[tokio::test]
async fn job_completes_with_output_and_exit_code() {
    let mgr = BackgroundManager::new();
    let id = mgr.start_job(job("echo bg-hello"), spec("echo bg-hello")).unwrap();
    let view = wait_terminal(&mgr, id).await;
    assert_eq!(view.status, JobStatus::Completed);
    assert_eq!(view.outcome.as_ref().unwrap().exit_code, Some(0));
    // 输出经 reader 泵入输出环，托管游标可消费。
    let read = mgr.registry().read(&id, &owner()).unwrap();
    let text: String = read.chunks.iter().map(|c| c.text.as_str()).collect();
    assert!(text.contains("bg-hello"), "output: {text}");
}

#[tokio::test]
async fn nonzero_exit_settles_failed_with_code() {
    let mgr = BackgroundManager::new();
    let id = mgr.start_job(job("exit 3"), spec("exit 3")).unwrap();
    let view = wait_terminal(&mgr, id).await;
    assert_eq!(view.status, JobStatus::Failed);
    assert_eq!(view.outcome.as_ref().unwrap().detail.as_deref(), Some("exit code: 3"));
    assert_eq!(view.outcome.as_ref().unwrap().exit_code, Some(3));
}

#[tokio::test]
async fn kill_records_reason_and_settles_killed() {
    let mgr = BackgroundManager::new();
    // 长驻命令：Windows 用 ping 充当 sleep（timeout 需 stdin）。
    let long = if cfg!(windows) { "ping -n 31 127.0.0.1 > nul" } else { "sleep 30" };
    let id = mgr.start_job(job("long sleep"), spec(long)).unwrap();
    assert_eq!(
        mgr.registry().kill(&id, &owner(), "test kill", KillOrigin::System).unwrap(),
        KillResult::Requested
    );
    let view = wait_terminal(&mgr, id).await;
    assert_eq!(view.status, JobStatus::Killed);
    assert_eq!(view.outcome.as_ref().unwrap().detail.as_deref(), Some("stopped: test kill"));
}

#[tokio::test]
async fn settle_event_carries_label_and_owner() {
    let mgr = BackgroundManager::new();
    let mut events = mgr.registry().subscribe_settled();
    let id = mgr.start_job(job("echo labeled"), spec("echo x")).unwrap();
    wait_terminal(&mgr, id).await;
    let event = events.try_recv().unwrap();
    assert_eq!(event.id, id);
    assert_eq!(event.label, "echo labeled");
    assert_eq!(event.owner, owner());
}

#[tokio::test]
async fn owner_limit_rejects_and_recycles_orphan() {
    let mgr = BackgroundManager::with_registry(Arc::new(JobRegistry::with_max_per_owner(1)));
    let long = if cfg!(windows) { "ping -n 31 127.0.0.1 > nul" } else { "sleep 30" };
    let first = mgr.start_job(job("first"), spec(long)).unwrap();
    let err = mgr.start_job(job("second"), spec("echo x")).unwrap_err();
    assert!(matches!(err, JobError::LimitReached { .. }), "err: {err:?}");
    // 第一个任务不受影响，仍可终止并结算（孤儿进程已被回收，不留悬挂）。
    assert_eq!(
        mgr.registry().kill(&first, &owner(), "cleanup", KillOrigin::System).unwrap(),
        KillResult::Requested
    );
    wait_terminal(&mgr, first).await;
}
