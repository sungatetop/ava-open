//! registry 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::{
    JobError, JobRegistry, KillResult, SettledEvent, OUTPUT_TAIL_LIMIT, SETTLED_RETENTION,
};
use crate::jobs::ring::Channel;
use crate::jobs::types::{
    JobCancel, JobId, JobKind, JobOutcome, JobSpec, JobStatus, KillOrigin, SessionId,
};

fn owner(name: &str) -> SessionId {
    SessionId::new(name)
}

fn spec(owner_name: &str) -> JobSpec {
    JobSpec { kind: JobKind::Bash, label: "echo hi".into(), owner: owner(owner_name) }
}

/// cancel 探针：记录是否被调用及 reason。
struct CancelSpy(Arc<AtomicBool>, Arc<std::sync::Mutex<Vec<String>>>);

impl CancelSpy {
    fn new() -> (Self, Arc<AtomicBool>, Arc<std::sync::Mutex<Vec<String>>>) {
        let called = Arc::new(AtomicBool::new(false));
        let reasons = Arc::new(std::sync::Mutex::new(Vec::new()));
        (Self(Arc::clone(&called), Arc::clone(&reasons)), called, reasons)
    }
}

impl JobCancel for CancelSpy {
    fn cancel(&self, reason: &str) {
        self.0.store(true, Ordering::SeqCst);
        self.1.lock().unwrap().push(reason.to_string());
    }
}

fn outcome(status: JobStatus) -> JobOutcome {
    JobOutcome { status, detail: None, exit_code: Some(0) }
}

#[test]
fn start_get_list_are_owner_scoped() {
    let registry = JobRegistry::new();
    let a = spec("sess-a");
    let id_a = registry.start(a, Arc::new(CancelSpy::new().0)).unwrap();
    let id_b = registry.start(spec("sess-b"), Arc::new(CancelSpy::new().0)).unwrap();

    // owner 只见自己的任务。
    let list_a = registry.list(&owner("sess-a"));
    assert_eq!(list_a.len(), 1);
    assert_eq!(list_a[0].id, id_a);
    assert_eq!(list_a[0].status, JobStatus::Running);

    // 越权读报 OwnerMismatch；未知 id 报 Unknown。
    assert_eq!(registry.get(&id_b, &owner("sess-a")), Err(JobError::OwnerMismatch(id_b)));
    assert_eq!(
        registry.get(&JobId::new(JobKind::Bash, 999), &owner("sess-a")),
        Err(JobError::Unknown(JobId::new(JobKind::Bash, 999)))
    );

    // id 显示形式与解析可逆。
    assert_eq!(id_a.to_string(), "bash-1");
    assert_eq!(JobId::parse("bash-1"), Some(id_a));
}

#[test]
fn start_enforces_per_owner_limit() {
    let registry = JobRegistry::with_max_per_owner(2);
    registry.start(spec("s"), Arc::new(CancelSpy::new().0)).unwrap();
    registry.start(spec("s"), Arc::new(CancelSpy::new().0)).unwrap();
    let err = registry.start(spec("s"), Arc::new(CancelSpy::new().0)).unwrap_err();
    assert_eq!(err, JobError::LimitReached { owner: owner("s"), max: 2 });
}

#[test]
fn settle_is_first_wins_and_rejects_non_terminal() {
    let registry = JobRegistry::new();
    let id = registry.start(spec("s"), Arc::new(CancelSpy::new().0)).unwrap();

    // 非终态 status 拒绝。
    assert!(!registry.settle(&id, outcome(JobStatus::Running)));
    assert!(registry.get(&id, &owner("s")).unwrap().outcome.is_none());

    // 首次 settle 生效，重复 settle 被忽略。
    assert!(registry.settle(&id, outcome(JobStatus::Completed)));
    assert!(!registry.settle(&id, outcome(JobStatus::Killed)));
    let view = registry.get(&id, &owner("s")).unwrap();
    assert_eq!(view.status, JobStatus::Completed);
    assert_eq!(view.finished_at, Some(view.finished_at.unwrap()));
}

#[tokio::test]
async fn wait_returns_on_settle_and_times_out_normally() {
    let registry = Arc::new(JobRegistry::new());
    let id = registry.start(spec("s"), Arc::new(CancelSpy::new().0)).unwrap();

    // 超时是正常结果：返回当前投影（Running），不报错。
    let view = registry.wait(&id, &owner("s"), Duration::from_millis(20)).await.unwrap();
    assert_eq!(view.status, JobStatus::Running);

    // settle 唤醒等待中的 waiter。
    let reg = Arc::clone(&registry);
    let waiter = tokio::spawn(async move {
        reg.wait(&id, &owner("s"), Duration::from_secs(5)).await.unwrap()
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    registry.settle(&id, outcome(JobStatus::Failed));
    let view = waiter.await.unwrap();
    assert_eq!(view.status, JobStatus::Failed);

    // 已 settle 的任务 wait 立即返回终态投影。
    let view = registry.wait(&id, &owner("s"), Duration::from_millis(20)).await.unwrap();
    assert_eq!(view.status, JobStatus::Failed);
}

#[test]
fn kill_forwards_reason_and_is_idempotent() {
    let registry = JobRegistry::new();
    let (cancel, called, reasons) = CancelSpy::new();
    let id = registry.start(spec("s"), Arc::new(cancel)).unwrap();

    assert_eq!(
        registry.kill(&id, &owner("s"), "user stopped", KillOrigin::System),
        Ok(KillResult::Requested)
    );
    assert!(called.load(Ordering::SeqCst));
    assert_eq!(reasons.lock().unwrap().as_slice(), ["user stopped"]);
    assert_eq!(registry.get(&id, &owner("s")).unwrap().status, JobStatus::Stopping);

    // 已置 Stopping 后仍可重复请求（幂等）；settle 后返回 AlreadyFinished。
    assert_eq!(registry.kill(&id, &owner("s"), "again", KillOrigin::System), Ok(KillResult::Requested));
    assert!(registry.settle(&id, outcome(JobStatus::Killed)));
    assert_eq!(
        registry.kill(&id, &owner("s"), "again", KillOrigin::System),
        Ok(KillResult::AlreadyFinished)
    );
}

#[tokio::test]
async fn kill_origin_marks_killed_by_model_on_settled_event() {
    let registry = Arc::new(JobRegistry::new());
    let mut events = registry.subscribe_settled();

    // 模型 kill → settle 事件带 killed_by_model = true。
    let id_a = registry.start(spec("s"), Arc::new(CancelSpy::new().0)).unwrap();
    assert_eq!(
        registry.kill(&id_a, &owner("s"), "model kill", KillOrigin::Model),
        Ok(KillResult::Requested)
    );
    assert!(registry.settle(&id_a, outcome(JobStatus::Killed)));
    let event = events.recv().await.unwrap();
    assert_eq!(event.id, id_a);
    assert!(event.killed_by_model);

    // 系统 kill → 不置位。
    let id_b = registry.start(spec("s"), Arc::new(CancelSpy::new().0)).unwrap();
    assert_eq!(
        registry.kill(&id_b, &owner("s"), "system kill", KillOrigin::System),
        Ok(KillResult::Requested)
    );
    assert!(registry.settle(&id_b, outcome(JobStatus::Killed)));
    let event = events.recv().await.unwrap();
    assert!(!event.killed_by_model);

    // 已终态后 kill 返回 AlreadyFinished，settle 已先发生且不置位。
    let id_c = registry.start(spec("s"), Arc::new(CancelSpy::new().0)).unwrap();
    assert!(registry.settle(&id_c, outcome(JobStatus::Completed)));
    assert_eq!(
        registry.kill(&id_c, &owner("s"), "late kill", KillOrigin::Model),
        Ok(KillResult::AlreadyFinished)
    );
    let event = events.recv().await.unwrap();
    assert!(!event.killed_by_model);

    // 幂等重复 kill：任一 Model 来源即置位（先 System 后 Model 也抑制）。
    let id_d = registry.start(spec("s"), Arc::new(CancelSpy::new().0)).unwrap();
    assert_eq!(
        registry.kill(&id_d, &owner("s"), "system first", KillOrigin::System),
        Ok(KillResult::Requested)
    );
    assert_eq!(
        registry.kill(&id_d, &owner("s"), "model second", KillOrigin::Model),
        Ok(KillResult::Requested)
    );
    assert!(registry.settle(&id_d, outcome(JobStatus::Killed)));
    let event = events.recv().await.unwrap();
    assert!(event.killed_by_model);
}

#[tokio::test]
async fn settled_event_carries_output_tail_preview() {
    let registry = Arc::new(JobRegistry::new());
    let mut events = registry.subscribe_settled();

    // 短输出：原样随事件带出。
    let id_a = registry.start(spec("a"), Arc::new(CancelSpy::new().0)).unwrap();
    registry.append(&id_a, Channel::Stdout, "short-out");
    assert!(registry.settle(&id_a, outcome(JobStatus::Completed)));
    let event = events.recv().await.unwrap();
    assert_eq!(event.output_tail.as_deref(), Some("short-out"));

    // 超限截断：尾部 1KB 保留 + `…` 前缀标记；Log 旁白不进预览。
    let id_b = registry.start(spec("b"), Arc::new(CancelSpy::new().0)).unwrap();
    let big = "y".repeat(OUTPUT_TAIL_LIMIT * 3);
    registry.append(&id_b, Channel::Stdout, &big);
    registry.append(&id_b, Channel::Log, "producer aside");
    assert!(registry.settle(&id_b, outcome(JobStatus::Completed)));
    let event = events.recv().await.unwrap();
    let tail = event.output_tail.unwrap();
    assert!(tail.starts_with('…'), "tail: {tail}");
    assert!(tail.len() <= OUTPUT_TAIL_LIMIT + "…".len());
    assert!(tail.ends_with(&big[big.len() - OUTPUT_TAIL_LIMIT..]));

    // 无输出：None。
    let id_c = registry.start(spec("c"), Arc::new(CancelSpy::new().0)).unwrap();
    assert!(registry.settle(&id_c, outcome(JobStatus::Completed)));
    let event = events.recv().await.unwrap();
    assert_eq!(event.output_tail, None);
}

#[tokio::test]
async fn settled_event_reports_awaited_correctly() {
    let registry = Arc::new(JobRegistry::new());
    let mut events = registry.subscribe_settled();

    // 场景一：waiter 在等待中 → awaited = true。
    let id_a = registry.start(spec("s"), Arc::new(CancelSpy::new().0)).unwrap();
    let reg = Arc::clone(&registry);
    let waiter =
        tokio::spawn(async move { reg.wait(&id_a, &owner("s"), Duration::from_secs(5)).await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(registry.settle(&id_a, outcome(JobStatus::Completed)));
    waiter.await.unwrap().unwrap();
    let event = events.recv().await.unwrap();
    assert_eq!(event.id, id_a);
    assert!(event.awaited);

    // 场景二：无 waiter 直接 settle → awaited = false。
    let id_b = registry.start(spec("s"), Arc::new(CancelSpy::new().0)).unwrap();
    assert!(registry.settle(&id_b, outcome(JobStatus::Completed)));
    let event = events.recv().await.unwrap();
    assert_eq!(event.id, id_b);
    assert!(!event.awaited);
}

#[test]
fn read_cursor_is_registry_managed_and_read_at_is_independent() {
    let registry = JobRegistry::new();
    let id = registry.start(spec("s"), Arc::new(CancelSpy::new().0)).unwrap();

    registry.append(&id, Channel::Stdout, "part1;");
    let first = registry.read(&id, &owner("s")).unwrap();
    assert_eq!(first.chunks.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), vec!["part1;"]);

    registry.append(&id, Channel::Stderr, "part2;");
    let second = registry.read(&id, &owner("s")).unwrap();
    assert_eq!(second.chunks.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), vec!["part2;"]);

    // 观察读不受游标影响，可重看全量。
    let observed = registry.read_at(&id, &owner("s"), 0).unwrap();
    assert_eq!(
        observed.chunks.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
        vec!["part1;", "part2;"]
    );

    // append 到已 settle 的任务被忽略。
    assert!(registry.settle(&id, outcome(JobStatus::Completed)));
    registry.append(&id, Channel::Stdout, "late");
    assert!(registry.read(&id, &owner("s")).unwrap().chunks.is_empty());
    // settle 后 retention 收紧到 SETTLED_RETENTION。
    assert!(registry.get(&id, &owner("s")).unwrap().output_total <= SETTLED_RETENTION as u64);
}

#[tokio::test]
async fn cleanup_owner_kills_live_and_removes_all_records() {
    let registry = Arc::new(JobRegistry::new());
    let (cancel_a, called_a, _) = CancelSpy::new();
    let id_a = registry.start(spec("s"), Arc::new(cancel_a)).unwrap();
    let (cancel_b, called_b, _) = CancelSpy::new();
    let id_b = registry.start(spec("s"), Arc::new(cancel_b)).unwrap();
    assert!(registry.settle(&id_b, outcome(JobStatus::Completed)));

    // 模拟生产者响应 cancel：稍后 settle id_a。
    let reg = Arc::clone(&registry);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(reg.settle(&id_a, outcome(JobStatus::Killed)));
    });

    let removed = registry.cleanup_owner(&owner("s")).await;
    assert_eq!(removed, 2);
    assert!(called_a.load(Ordering::SeqCst));
    // 已 settle 的任务（id_b）只被移除，不再 cancel。
    assert!(!called_b.load(Ordering::SeqCst));
    assert!(registry.list(&owner("s")).is_empty());
    assert_eq!(registry.get(&id_a, &owner("s")), Err(JobError::Unknown(id_a)));
}

#[test]
fn append_updates_view_byte_counters() {
    let registry = JobRegistry::new();
    let id = registry.start(spec("s"), Arc::new(CancelSpy::new().0)).unwrap();
    registry.append(&id, Channel::Stdout, "abc");
    registry.append(&id, Channel::Stderr, "de");
    let view = registry.get(&id, &owner("s")).unwrap();
    assert_eq!(view.output_total, 5);
    assert_eq!(view.output_earliest, 0);
}

#[test]
fn settled_event_payload_carries_outcome() {
    let registry = JobRegistry::new();
    let mut events = registry.subscribe_settled();
    let id = registry.start(spec("s"), Arc::new(CancelSpy::new().0)).unwrap();
    let mut outcome = outcome(JobStatus::Failed);
    outcome.detail = Some("exit code: 3".into());
    outcome.exit_code = Some(3);
    assert!(registry.settle(&id, outcome.clone()));
    let event: SettledEvent = events.try_recv().unwrap();
    assert_eq!(event.outcome, outcome);
    assert_eq!(event.owner, owner("s"));
}

#[test]
fn settle_spills_full_output_before_trim_when_root_injected() {
    let tmp = std::env::temp_dir().join(format!("ava_registry_spill_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let registry = JobRegistry::new();
    registry.set_spill_root(tmp.clone());
    let id = registry.start(spec("s"), Arc::new(CancelSpy::new().0)).unwrap();

    // 多块输出（远超 SETTLED_RETENTION），Log 通道旁白不得进入转存。
    registry.append(&id, Channel::Stdout, "head;");
    let big = "x".repeat(SETTLED_RETENTION * 2);
    registry.append(&id, Channel::Stdout, &big);
    registry.append(&id, Channel::Log, "producer aside");

    assert!(registry.settle(&id, outcome(JobStatus::Completed)));

    // 路径回填且文件内容 = trim 前全量（settle 后环只剩尾部）。
    let view = registry.get(&id, &owner("s")).unwrap();
    let path = std::path::PathBuf::from(view.log_file.as_deref().unwrap());
    assert_eq!(path, tmp.join("s").join(format!("{id}.log")));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("head;{big}")
    );
    assert!(view.output_total <= SETTLED_RETENTION as u64 + view.output_earliest);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn cleanup_owner_removes_spill_directory() {
    let tmp =
        std::env::temp_dir().join(format!("ava_registry_spill_clean_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let registry = JobRegistry::new();
    registry.set_spill_root(tmp.clone());
    let id = registry.start(spec("s"), Arc::new(CancelSpy::new().0)).unwrap();
    registry.append(&id, Channel::Stdout, "out");
    assert!(registry.settle(&id, outcome(JobStatus::Completed)));
    assert!(registry.get(&id, &owner("s")).unwrap().log_file.is_some());

    assert_eq!(registry.cleanup_owner(&owner("s")).await, 1);
    assert!(!tmp.join("s").exists());
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn settle_without_spill_root_leaves_log_file_none() {
    let registry = JobRegistry::new();
    let id = registry.start(spec("s"), Arc::new(CancelSpy::new().0)).unwrap();
    registry.append(&id, Channel::Stdout, "out");
    assert!(registry.settle(&id, outcome(JobStatus::Completed)));
    assert_eq!(registry.get(&id, &owner("s")).unwrap().log_file, None);
}
