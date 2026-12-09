//! `tasks` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use ava_harness::transcript::UserPartition;
use serial_test::serial;

/// 测试临时数据目录（避免在源码目录落盘 `user.db`），测试结束后清理。
fn temp_data_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_tasks_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("创建临时目录失败");
    dir
}

#[test]
#[serial]
fn next_run_interval() {
    let dir = temp_data_dir("interval");
    let mgr = TaskManager::new(&dir);
    let base = Utc::now();
    let next = mgr.calculate_next_run("*/5m", base).unwrap();
    assert_eq!(next, base + chrono::Duration::minutes(5));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn next_run_once() {
    let dir = temp_data_dir("once");
    let mgr = TaskManager::new(&dir);
    let base = Utc::now();
    let at = (base + chrono::Duration::hours(1)).to_rfc3339();
    let next = mgr.calculate_next_run(&format!("at:{at}"), base).unwrap();
    assert!(next > base);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn next_run_cron_five_fields() {
    let dir = temp_data_dir("cron");
    let mgr = TaskManager::new(&dir);
    let base = Utc::now();
    let next = mgr.calculate_next_run("0 0 8 * * *", base).unwrap();
    assert!(next > base);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn task_status_roundtrip() {
    assert_eq!(TaskStatus::from_str_opt("Idle"), TaskStatus::Idle);
    assert_eq!(TaskStatus::from_str_opt("Running"), TaskStatus::Running);
    assert_eq!(TaskStatus::from_str_opt("Success"), TaskStatus::Success);
    assert_eq!(
        TaskStatus::from_str_opt("Failed:boom"),
        TaskStatus::Failed("boom".into())
    );
}

#[test]
#[serial]
fn status_as_str_embeds_error() {
    assert_eq!(TaskStatus::Failed("x".into()).as_str(), "Failed:x");
}

#[test]
#[serial]
fn running_ids_roundtrip() {
    let dir = temp_data_dir("running_ids");
    let mgr = TaskManager::new(&dir);
    assert!(!mgr.is_running("t1"));
    assert!(mgr.try_begin_run("t1"));
    assert!(mgr.is_running("t1"));
    // 重复占用失败，保证并发触发互斥。
    assert!(!mgr.try_begin_run("t1"));
    mgr.release_run("t1");
    assert!(!mgr.is_running("t1"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn session_mode_roundtrip() {
    assert_eq!(SessionMode::Independent.as_str(), "independent");
    assert_eq!(SessionMode::Single.as_str(), "single");
    assert_eq!(
        SessionMode::from_str_opt("independent"),
        Some(SessionMode::Independent)
    );
    assert_eq!(
        SessionMode::from_str_opt("single"),
        Some(SessionMode::Single)
    );
    // 未知历史值不猜测，交由读取方回退默认。
    assert_eq!(SessionMode::from_str_opt("weird"), None);
}

#[test]
#[serial]
fn task_input_session_mode_defaults_to_independent() {
    // 旧版请求体缺省 session_mode 字段时向后兼容，默认独立会话。
    let input: TaskInput =
        serde_json::from_str(r#"{"description":"d","cron":"*/5m","prompt":"p"}"#)
            .expect("反序列化失败");
    assert_eq!(input.session_mode, SessionMode::Independent);
    assert_eq!(input.workspace_path, None);
}

#[test]
#[serial]
fn legacy_row_defaults_to_independent() {
    // 存量行（迁移默认值）/未知历史值读取时回退 Independent。
    let dir = temp_data_dir("legacy_mode");
    let mgr = TaskManager::new(&dir);
    mgr.pool
        .get_in(&UserPartition::public(&dir))
        .expect("获取连接失败")
        .execute(
            "INSERT INTO tasks (id, description, cron, prompt, workspace_path, enabled,
                 last_run, next_run, created_at, status, session_mode)
             VALUES ('t1', '旧任务', '*/1m', 'p', NULL, 1, NULL, NULL,
                 '2026-01-01T00:00:00+00:00', 'Idle', 'weird')",
            [],
        )
        .expect("写入任务失败");
    let task = mgr.get("t1").expect("任务应存在");
    assert_eq!(task.session_mode, SessionMode::Independent);
    assert_eq!(task.session_id, None);
    // v15 来源列：存量行迁移默认 owner，调度行为零变化。
    assert_eq!(task.source, TaskSource::Owner);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn single_mode_binding_persists_and_clears_on_switch() {
    let dir = temp_data_dir("session_mode");
    let mgr = TaskManager::new(&dir);
    let id = mgr
        .add_task(TaskInput {
            description: "日报".into(),
            cron: "*/5m".into(),
            prompt: "p".into(),
            workspace_path: None,
            session_mode: SessionMode::Single,
            source: TaskSource::Owner,
        })
        .await
        .expect("创建任务失败");

    // Single 模式创建后尚未绑定会话。
    let task = mgr.get(&id).expect("任务应存在");
    assert_eq!(task.session_mode, SessionMode::Single);
    assert_eq!(task.session_id, None);

    // 未知任务绑定应报错。
    assert!(mgr.bind_session("nope", "sess-x").await.is_err());

    // 首次触发绑定会话并落库持久。
    mgr.bind_session(&id, "sess-1").await.expect("绑定失败");
    let task = mgr.get(&id).expect("任务应存在");
    assert_eq!(task.session_mode, SessionMode::Single);
    assert_eq!(task.session_id.as_deref(), Some("sess-1"));

    // 保持 Single 更新：沿用既有绑定，不丢失上下文。
    mgr.update_task(
        &id,
        TaskInput {
            description: "日报（改）".into(),
            cron: "*/5m".into(),
            prompt: "p2".into(),
            workspace_path: None,
            session_mode: SessionMode::Single,
            source: TaskSource::Owner,
        },
    )
    .await
    .expect("更新任务失败");
    let task = mgr.get(&id).expect("任务应存在");
    assert_eq!(task.description, "日报（改）");
    assert_eq!(task.session_mode, SessionMode::Single);
    assert_eq!(task.session_id.as_deref(), Some("sess-1"));

    // 切回 Independent：清空绑定。
    mgr.update_task(
        &id,
        TaskInput {
            description: "日报（改）".into(),
            cron: "*/5m".into(),
            prompt: "p2".into(),
            workspace_path: None,
            session_mode: SessionMode::Independent,
            source: TaskSource::Owner,
        },
    )
    .await
    .expect("更新任务失败");
    let task = mgr.get(&id).expect("任务应存在");
    assert_eq!(task.session_mode, SessionMode::Independent);
    assert_eq!(task.session_id, None);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn task_source_roundtrip() {
    assert_eq!(TaskSource::Owner.as_str(), "owner");
    assert_eq!(TaskSource::Butler.as_str(), "butler");
    assert_eq!(TaskSource::from_str_opt("owner"), Some(TaskSource::Owner));
    assert_eq!(TaskSource::from_str_opt("butler"), Some(TaskSource::Butler));
    // 未知历史值不猜测，交由读取方回退 Owner。
    assert_eq!(TaskSource::from_str_opt("weird"), None);
}

#[test]
#[serial]
fn task_input_source_defaults_to_owner() {
    // 旧版请求体缺省 source 字段时向后兼容，默认用户任务。
    let input: TaskInput =
        serde_json::from_str(r#"{"description":"d","cron":"*/5m","prompt":"p"}"#)
            .expect("反序列化失败");
    assert_eq!(input.source, TaskSource::Owner);
}

#[tokio::test]
#[serial]
async fn butler_task_roundtrip_and_count() {
    let dir = temp_data_dir("butler_source");
    let mgr = TaskManager::new(&dir);
    let owner_id = mgr
        .add_task(TaskInput {
            description: "用户任务".into(),
            cron: "*/5m".into(),
            prompt: "p".into(),
            workspace_path: None,
            session_mode: SessionMode::Independent,
            source: TaskSource::Owner,
        })
        .await
        .expect("创建任务失败");
    let butler_id = mgr
        .add_task(TaskInput {
            description: "30 分钟后跟进".into(),
            cron: format!(
                "at:{}",
                (Utc::now() + chrono::Duration::minutes(30)).to_rfc3339()
            ),
            prompt: "看看结果".into(),
            workspace_path: None,
            session_mode: SessionMode::Independent,
            source: TaskSource::Butler,
        })
        .await
        .expect("创建任务失败");
    assert_eq!(mgr.get(&owner_id).unwrap().source, TaskSource::Owner);
    assert_eq!(mgr.get(&butler_id).unwrap().source, TaskSource::Butler);
    assert_eq!(mgr.count_by_source(TaskSource::Butler), 1);
    assert_eq!(mgr.count_by_source(TaskSource::Owner), 1);

    // UI 编辑不改变任务归属（update 不回写 source 列）。
    mgr.update_task(
        &butler_id,
        TaskInput {
            description: "改名".into(),
            cron: "*/5m".into(),
            prompt: "p2".into(),
            workspace_path: None,
            session_mode: SessionMode::Independent,
            source: TaskSource::Owner,
        },
    )
    .await
    .expect("更新任务失败");
    assert_eq!(mgr.get(&butler_id).unwrap().source, TaskSource::Butler);
    assert_eq!(mgr.count_by_source(TaskSource::Butler), 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[serial]
async fn mark_task_reminded_disables_oneshot_keeps_status() {
    let dir = temp_data_dir("reminded");
    let mgr = TaskManager::new(&dir);
    let at = (Utc::now() - chrono::Duration::minutes(1)).to_rfc3339();
    let id = mgr
        .add_task(TaskInput {
            description: "一次性提醒".into(),
            cron: format!("at:{at}"),
            prompt: "p".into(),
            workspace_path: None,
            session_mode: SessionMode::Independent,
            source: TaskSource::Butler,
        })
        .await
        .expect("创建任务失败");
    mgr.mark_task_reminded(&id, Utc::now())
        .await
        .expect("落账失败");
    let task = mgr.get(&id).expect("任务应存在");
    assert!(!task.enabled, "一次性任务提醒后应自动禁用");
    assert!(task.last_run.is_some());
    // 信件型触发不置 Running：无 task 会话执行生命周期，无收尾方回写。
    assert_eq!(task.status, TaskStatus::Idle);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn butler_trigger_gate_blocks_kill_switch() {
    let state = crate::butler::attention::AttentionState {
        kill_switch: true,
        ..Default::default()
    };
    assert!(!butler_trigger_allowed(&state));
}

#[test]
#[serial]
fn butler_trigger_gate_blocks_quiet_hours() {
    // 全天静默区间：无论当前本地时刻必命中。
    let state = crate::butler::attention::AttentionState {
        quiet_hours: Some(crate::butler::attention::QuietHours {
            start: "00:00".into(),
            end: "23:59".into(),
        }),
        ..Default::default()
    };
    assert!(!butler_trigger_allowed(&state));
}

#[test]
#[serial]
fn butler_trigger_gate_allows_default() {
    assert!(butler_trigger_allowed(
        &crate::butler::attention::AttentionState::default()
    ));
}

#[test]
#[serial]
fn startup_resets_stale_running_status() {
    let dir = temp_data_dir("recover");
    {
        let mgr = TaskManager::new(&dir);
        // 直接写入一条 Running 任务，模拟上次进程中断遗留。
        mgr.pool
            .get_in(&UserPartition::public(&dir))
            .expect("获取连接失败")
            .execute(
                "INSERT INTO tasks (id, description, cron, prompt, workspace_path, enabled,
                     last_run, next_run, created_at, status)
                 VALUES ('t1', '中断任务', '*/1m', 'p', NULL, 1, NULL, NULL, '2026-01-01T00:00:00+00:00', 'Running')",
                [],
            )
            .expect("写入任务失败");
    }
    // 重新打开数据库：遗留 Running 应被回置 Idle，调度器得以继续触发。
    let mgr = TaskManager::new(&dir);
    let task = mgr.get("t1").expect("任务应存在");
    assert_eq!(task.status, TaskStatus::Idle);
    let _ = std::fs::remove_dir_all(&dir);
}
