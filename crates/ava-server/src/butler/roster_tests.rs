//! `roster` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::sessions::DelegationSnapshot;
use serial_test::serial;
use std::fs;
use std::path::PathBuf;

/// 测试统一按公共根分区（未登录语义）。
fn part(dir: &std::path::Path) -> ava_harness::transcript::UserPartition {
    ava_harness::transcript::UserPartition::public(dir)
}

/// 每测试独立临时目录（按 tag 区分，测试结束清理）。
fn temp_store(tag: &str) -> (PathBuf, RosterStore) {
    let dir = std::env::temp_dir().join(format!("ava_butler_roster_{}_{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    (dir.clone(), RosterStore::new_in(&part(&dir)))
}

fn cleanup(dir: &PathBuf) {
    let _ = fs::remove_dir_all(dir);
}

fn sample_worker(session_id: &str) -> RosterWorker {
    RosterWorker::provisioning(
        session_id.to_string(),
        "整理周报".to_string(),
        "C:/ws/demo".to_string(),
        ApprovalPolicy::Escalate,
        "2026-11-05T10:00:00".to_string(),
        /*agent_type*/ None,
        /*initiative*/ None,
    )
}

/// 带立项归属的预留条目（A3-1）。
fn initiative_worker(session_id: &str, initiative: &str) -> RosterWorker {
    RosterWorker::provisioning(
        session_id.to_string(),
        "子任务".to_string(),
        "C:/ws/demo".to_string(),
        ApprovalPolicy::Escalate,
        "2026-11-05T10:00:00".to_string(),
        /*agent_type*/ None,
        Some(initiative.to_string()),
    )
}

fn snapshot(parent: Option<&str>) -> DelegationSnapshot {
    DelegationSnapshot {
        parent_session_id: parent.map(String::from),
        title: "新会话".to_string(),
        workspace_path: "C:/ws/demo".to_string(),
        updated_at: "2026-11-05T10:00:00".to_string(),
    }
}

// ── 基础读写与原子性 ─────────────────────────────────────────────

#[test]
#[serial]
fn missing_file_loads_default() {
    let (dir, store) = temp_store("missing");
    let roster = store.load().unwrap();
    assert_eq!(roster, RosterFile::default());
    assert_eq!(roster.revision, 0);
    cleanup(&dir);
}

#[test]
#[serial]
fn mutate_persists_revision_and_round_trips() {
    let (dir, store) = temp_store("persist");
    store.provision(sample_worker("s1")).unwrap();
    // 重新构造 store（模拟重启后重读）：内容与 revision 均持久化。
    let reloaded = RosterStore::new_in(&part(&dir)).load().unwrap();
    assert_eq!(reloaded.revision, 1);
    assert_eq!(reloaded.workers.len(), 1);
    assert_eq!(reloaded.workers[0].status, WorkerStatus::Provisioning);
    // 原子写不残留 tmp 文件。
    assert!(!dir.join("butler").join("roster.json.tmp").exists());
    cleanup(&dir);
}

#[test]
#[serial]
fn closure_error_does_not_persist() {
    let (dir, store) = temp_store("err_noop");
    let err = store
        .mutate::<()>(|_roster| Err("业务校验失败".to_string()))
        .unwrap_err();
    assert_eq!(err, "业务校验失败");
    // 失败事务不落盘（revision 不变）。
    assert_eq!(store.load().unwrap(), RosterFile::default());
    cleanup(&dir);
}

// ── 三段式状态机（§5.2.2）───────────────────────────────────────

#[test]
#[serial]
fn three_phase_transition_and_revision_bump() {
    let (dir, store) = temp_store("three_phase");
    store.provision(sample_worker("s1")).unwrap();
    assert_eq!(
        store.worker("s1").unwrap().unwrap().status,
        WorkerStatus::Provisioning
    );
    store.admit("s1").unwrap();
    assert_eq!(
        store.worker("s1").unwrap().unwrap().status,
        WorkerStatus::Queued
    );
    store.mark_running("s1").unwrap();
    let w = store.worker("s1").unwrap().unwrap();
    assert_eq!(w.status, WorkerStatus::Running);
    // 每次事务 revision 自增（dsh B5 留痕）：provision + admit + running = 3。
    assert_eq!(store.load().unwrap().revision, 3);
    cleanup(&dir);
}

#[test]
#[serial]
fn provision_duplicate_rejected() {
    let (dir, store) = temp_store("dup");
    store.provision(sample_worker("s1")).unwrap();
    let err = store.provision(sample_worker("s1")).unwrap_err();
    assert!(err.contains("不可重复预留"));
    assert_eq!(store.load().unwrap().workers.len(), 1);
    cleanup(&dir);
}

#[test]
#[serial]
fn illegal_transition_rejected_and_state_untouched() {
    let (dir, store) = temp_store("illegal");
    store.provision(sample_worker("s1")).unwrap();
    store.admit("s1").unwrap();
    store.mark_running("s1").unwrap();
    // Provisioning→Queued 顺序固定：已 Running 再 admit 非法。
    let err = store.admit("s1").unwrap_err();
    assert!(err.contains("非法"), "实际错误: {err}");
    assert_eq!(
        store.worker("s1").unwrap().unwrap().status,
        WorkerStatus::Running
    );
    cleanup(&dir);
}

#[test]
#[serial]
fn settle_fail_count_zeros_on_success_and_increments_on_failure() {
    let (dir, store) = temp_store("fail_count");
    store.provision(sample_worker("s1")).unwrap();
    store.admit("s1").unwrap();
    store.mark_running("s1").unwrap();
    // 连续失败递增。
    assert_eq!(store.settle_fail_count("s1", false).unwrap(), 1);
    assert_eq!(store.settle_fail_count("s1", false).unwrap(), 2);
    // 成功归零（重派成功后计数重置）。
    assert_eq!(store.settle_fail_count("s1", true).unwrap(), 0);
    // 再失败从 0 重新起算。
    assert_eq!(store.settle_fail_count("s1", false).unwrap(), 1);
    cleanup(&dir);
}

#[test]
#[serial]
fn mark_failed_shares_fail_count_semantics() {
    let (dir, store) = temp_store("fail_count_dispatch");
    store.provision(sample_worker("s1")).unwrap();
    store.admit("s1").unwrap();
    store.mark_running("s1").unwrap();
    store.settle_fail_count("s1", false).unwrap();
    // 投递失败路径（mark_failed）与结算失败共享计数语义（A2-3）。
    store.mark_failed("s1", "任务投递失败").unwrap();
    let w = store.worker("s1").unwrap().unwrap();
    assert_eq!(w.fail_count, 2);
    assert_eq!(w.fail_reason.as_deref(), Some("任务投递失败"));
    cleanup(&dir);
}

#[test]
#[serial]
fn mark_failed_from_active_and_terminal_guard() {
    let (dir, store) = temp_store("failed");
    // Provisioning 崩溃（create 未闭合）→ Failed(reason)。
    store.provision(sample_worker("s1")).unwrap();
    store.mark_failed("s1", "create 失败").unwrap();
    let w = store.worker("s1").unwrap().unwrap();
    assert_eq!(w.status, WorkerStatus::Failed);
    assert_eq!(w.fail_reason.as_deref(), Some("create 失败"));
    // 终态不可再迁移。
    assert!(store.mark_failed("s1", "again").is_err());
    assert!(store.admit("s1").is_err());
    cleanup(&dir);
}

#[test]
#[serial]
fn set_digest_settles_and_is_idempotent() {
    let (dir, store) = temp_store("digest");
    store.provision(sample_worker("s1")).unwrap();
    store.admit("s1").unwrap();
    store.mark_running("s1").unwrap();
    store
        .set_digest("s1", "周报已生成", "2026-11-05T11:00:00")
        .unwrap();
    let w = store.worker("s1").unwrap().unwrap();
    assert_eq!(w.status, WorkerStatus::Settled);
    assert_eq!(w.digest.as_deref(), Some("周报已生成"));
    assert_eq!(w.settled_at.as_deref(), Some("2026-11-05T11:00:00"));
    // Settled 幂等刷新（多轮会话再次结算）。
    store
        .set_digest("s1", "追加轮次完成", "2026-11-05T12:00:00")
        .unwrap();
    let w = store.worker("s1").unwrap().unwrap();
    assert_eq!(w.digest.as_deref(), Some("追加轮次完成"));
    // Queued（未运行）无结算可投影。
    store.provision(sample_worker("s2")).unwrap();
    store.admit("s2").unwrap();
    assert!(store.set_digest("s2", "x", "t").is_err());
    cleanup(&dir);
}

// ── 查询投影 ─────────────────────────────────────────────────────

#[test]
#[serial]
fn worker_and_active_workers_queries() {
    let (dir, store) = temp_store("query");
    assert_eq!(store.worker("s1").unwrap(), None);
    store.provision(sample_worker("s1")).unwrap();
    store.provision(sample_worker("s2")).unwrap();
    store.mark_failed("s2", "x").unwrap();
    let active = store.active_workers().unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].session_id, "s1");
    cleanup(&dir);
}

// ── 派发选型投影（§2.2）─────────────────────────────────────────

#[test]
#[serial]
fn set_agent_type_records_and_clears() {
    let (dir, store) = temp_store("agent_type");
    store.provision(sample_worker("s1")).unwrap();
    let mut bound = sample_worker("s1");
    bound.agent_type = Some("rust-expert".to_string());
    store
        .set_agent_type("s1", Some("rust-expert".to_string()))
        .unwrap();
    assert_eq!(store.worker("s1").unwrap(), Some(bound));
    // 绑定失败回退：清除记录（None = 主智能体）。
    store.set_agent_type("s1", None).unwrap();
    assert_eq!(store.worker("s1").unwrap().unwrap().agent_type, None);
    cleanup(&dir);
}

// ── 重启对账（§5.3.1，纯函数）───────────────────────────────────

#[test]
#[serial]
fn reconcile_orphans_to_failed() {
    let (dir, store) = temp_store("orphan");
    // Provisioning（崩溃窗口）+ Running（会话被删）：均无对应会话 → Failed。
    store.provision(sample_worker("ghost-a")).unwrap();
    store.provision(sample_worker("ghost-b")).unwrap();
    store.admit("ghost-b").unwrap();
    store.mark_running("ghost-b").unwrap();
    // 存活会话不在对账范围。
    let sessions = HashMap::from([("live".to_string(), snapshot(Some("butler-1")))]);

    let report = store
        .mutate(|r| Ok(reconcile_impl(r, &sessions, "butler-1")))
        .unwrap();
    assert_eq!(
        report.orphaned,
        vec!["ghost-a".to_string(), "ghost-b".to_string()]
    );
    for sid in ["ghost-a", "ghost-b"] {
        let w = store.worker(sid).unwrap().unwrap();
        assert_eq!(w.status, WorkerStatus::Failed);
        assert!(w.fail_reason.as_deref().unwrap().contains("孤儿"));
    }
    cleanup(&dir);
}

#[test]
#[serial]
fn reconcile_adopts_missing_with_parent() {
    let (dir, store) = temp_store("adopt");
    let sessions = HashMap::from([
        // 漏账：parent 指向 butler 但 roster 无 → 补登记 Queued。
        ("worker-1".to_string(), snapshot(Some("butler-1"))),
        // 用户手动创建（无 parent）→ 不登记。
        ("user-sess".to_string(), snapshot(None)),
        // parent 是别的会话 → 不登记。
        ("other-sess".to_string(), snapshot(Some("some-root"))),
    ]);

    let report = store
        .mutate(|r| Ok(reconcile_impl(r, &sessions, "butler-1")))
        .unwrap();
    assert_eq!(report.adopted, vec!["worker-1".to_string()]);
    assert!(report.orphaned.is_empty());
    let w = store.worker("worker-1").unwrap().unwrap();
    assert_eq!(w.status, WorkerStatus::Queued);
    assert_eq!(w.approval_policy, ApprovalPolicy::Escalate);
    assert_eq!(w.created_at, "2026-11-05T10:00:00");
    assert_eq!(store.worker("user-sess").unwrap(), None);
    assert_eq!(store.worker("other-sess").unwrap(), None);
    cleanup(&dir);
}

#[test]
#[serial]
fn reconcile_keeps_live_and_terminal_entries() {
    let (dir, store) = temp_store("keep");
    // 存活非终态：投影保留。
    store.provision(sample_worker("live")).unwrap();
    // 终态：对账不再改写。
    store.provision(sample_worker("done")).unwrap();
    store.admit("done").unwrap();
    store.mark_running("done").unwrap();
    store.set_digest("done", "完成", "t").unwrap();
    store.provision(sample_worker("dead")).unwrap();
    store.mark_failed("dead", "x").unwrap();
    let sessions = HashMap::from([
        ("live".to_string(), snapshot(Some("butler-1"))),
        ("dead".to_string(), snapshot(Some("butler-1"))),
    ]);

    let report = store
        .mutate(|r| Ok(reconcile_impl(r, &sessions, "butler-1")))
        .unwrap();
    assert!(report.is_empty());
    assert_eq!(
        store.worker("live").unwrap().unwrap().status,
        WorkerStatus::Provisioning
    );
    assert_eq!(
        store.worker("done").unwrap().unwrap().status,
        WorkerStatus::Settled
    );
    assert_eq!(
        store.worker("dead").unwrap().unwrap().status,
        WorkerStatus::Failed
    );
    cleanup(&dir);
}

#[test]
#[serial]
fn reconcile_is_idempotent() {
    let (dir, store) = temp_store("idempotent");
    store.provision(sample_worker("ghost")).unwrap();
    let sessions = HashMap::new();
    let first = store
        .mutate(|r| Ok(reconcile_impl(r, &sessions, "butler-1")))
        .unwrap();
    assert_eq!(first.orphaned, vec!["ghost".to_string()]);
    // 第二次对账：已终态不再产出报告。
    let second = store
        .mutate(|r| Ok(reconcile_impl(r, &sessions, "butler-1")))
        .unwrap();
    assert!(second.is_empty());
    assert_eq!(
        store.worker("ghost").unwrap().unwrap().status,
        WorkerStatus::Failed
    );
    cleanup(&dir);
}

// ── 立项归属与同立项硬顶（A3-1） ──────────────────────────────────

#[test]
#[serial]
fn initiative_roundtrip_and_legacy_compat() {
    let (dir, store) = temp_store("initiative_rt");
    store
        .provision(initiative_worker("w1", "季度报表"))
        .unwrap();
    assert_eq!(
        store.worker("w1").unwrap().unwrap().initiative.as_deref(),
        Some("季度报表")
    );
    // 旧台账（无 initiative 字段）反序列化为 None。
    let legacy = r#"{"revision":1,"workers":[{"session_id":"old","title":"t","workspace":"C:/ws","status":"Settled","approval_policy":"escalate","created_at":"2026-11-05T10:00:00"}],"escalations":[]}"#;
    fs::create_dir_all(dir.join(crate::butler::BUTLER_DIR)).unwrap();
    fs::write(
        dir.join(crate::butler::BUTLER_DIR).join("roster.json"),
        legacy,
    )
    .unwrap();
    assert_eq!(store.worker("old").unwrap().unwrap().initiative, None);
    cleanup(&dir);
}

#[test]
#[serial]
fn provision_caps_inflight_subtasks_per_initiative() {
    let (dir, store) = temp_store("initiative_cap");
    for i in 0..MAX_INITIATIVE_WORKERS {
        store
            .provision(initiative_worker(&format!("w{i}"), "季度报表"))
            .unwrap();
    }
    // 第 6 个在跑子任务被拒，且不落账。
    let err = store
        .provision(initiative_worker("w5", "季度报表"))
        .unwrap_err();
    assert!(err.contains("在跑子任务已达"), "{err}");
    assert!(store.worker("w5").unwrap().is_none());
    // 不同立项互不影响。
    store
        .provision(initiative_worker("other", "客户回访"))
        .unwrap();
    // 已结算的不占额度：结算一个后再派发同一立项。
    store.admit("w0").unwrap();
    store.mark_running("w0").unwrap();
    store
        .set_digest("w0", "完成", "2026-11-05T11:00:00")
        .unwrap();
    store
        .provision(initiative_worker("w5", "季度报表"))
        .unwrap();
    assert_eq!(
        store.worker("w5").unwrap().unwrap().status,
        WorkerStatus::Provisioning
    );
    // 未指定立项的派发不受任何上限约束。
    for i in 0..8 {
        store.provision(sample_worker(&format!("free{i}"))).unwrap();
    }
    cleanup(&dir);
}

// ── 用户分区与旧文件搬迁（UX 报告缺陷⑭） ─────────────────────────

#[test]
#[serial]
fn legacy_machine_file_migrates_into_user_partition() {
    let dir =
        std::env::temp_dir().join(format!("ava_butler_roster_migrate_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    // 旧机器级台账（含一个已结算 worker 条目）。
    let legacy_json = r#"{"revision":3,"workers":[{"session_id":"legacy-w","title":"整理周报","workspace":"C:/ws/demo","status":"Settled","approval_policy":"escalate","created_at":"2026-11-05T10:00:00"}],"escalations":[]}"#;
    fs::create_dir_all(dir.join(crate::butler::BUTLER_DIR)).unwrap();
    let legacy = dir.join(crate::butler::BUTLER_DIR).join("roster.json");
    fs::write(&legacy, legacy_json).unwrap();
    let partition_file = dir
        .join("users")
        .join("uid-roster-migrate")
        .join(crate::butler::BUTLER_DIR)
        .join("roster.json");

    let user =
        ava_harness::transcript::UserPartition::for_user(&dir, "uid-roster-migrate").unwrap();
    let store = RosterStore::new_in(&user);
    // 首次 load 触发搬迁：旧 worker 在分区读取路径下可见。
    assert!(store.worker("legacy-w").unwrap().is_some());
    assert!(partition_file.exists(), "分区文件应已落盘");
    assert!(
        legacy.exists(),
        "复制式搬迁保留旧文件（不与运行中写句柄竞争）"
    );
    // 幂等：删除旧文件后读取仍走分区（搬迁已完成，不回落机器级）。
    fs::remove_file(&legacy).unwrap();
    assert!(store.worker("legacy-w").unwrap().is_some());
    cleanup(&dir);
}

#[test]
#[serial]
fn corrupt_legacy_file_is_not_migrated() {
    let dir = std::env::temp_dir().join(format!("ava_butler_roster_migbad_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join(crate::butler::BUTLER_DIR)).unwrap();
    fs::write(
        dir.join(crate::butler::BUTLER_DIR).join("roster.json"),
        "{oops",
    )
    .unwrap();

    let user = ava_harness::transcript::UserPartition::for_user(&dir, "uid-roster-migbad").unwrap();
    let store = RosterStore::new_in(&user);
    assert!(
        store.load().unwrap().workers.is_empty(),
        "损坏旧文件不搬迁，回退空台账"
    );
    assert!(
        !dir.join("users")
            .join("uid-roster-migbad")
            .join(crate::butler::BUTLER_DIR)
            .join("roster.json")
            .exists(),
        "损坏内容不得进入分区"
    );
    cleanup(&dir);
}
