//! `partition` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

// 覆盖含已废弃进程级适配（`from_current` / `partition_dir_or`）的兼容行为。
#![allow(deprecated)]

use super::*;
use crate::transcript::user::{clear_current_user, current_user, partition_dir_or, set_current_user};
use serial_test::serial;

const UUID: &str = "d3b07384-d9a0-4c62-8b40-2f5c8a1b9e77";
const UUID_B: &str = "5f1e5d3c-9b2a-4d7e-8c6f-1a2b3c4d5e6f";

#[test]
fn for_user_builds_partition_under_users_root() {
    let base = std::path::Path::new("/tmp/ava-base");
    let p = UserPartition::for_user(base, UUID).unwrap();
    let root = base.join(crate::transcript::user::USERS_DIR_NAME).join(UUID);
    assert_eq!(p.root(), root, "分区根 = <data_dir>/users/<uid>");
    assert_eq!(p.data_dir(), base);
    assert_eq!(p.uid(), Some(UUID));
    // 派生路径逐字对齐旧 user.rs 布局（P1 验收断言）。
    assert_eq!(p.projects(), root.join("projects"));
    assert_eq!(p.user_db(), root.join("user.db"));
    assert_eq!(p.sessions_meta(), root.join("sessions_meta.json"));
    assert_eq!(p.secrets_file(), root.join("secrets.json"));
    assert_eq!(p.secrets_keys_dir(), root.join("keys"));
    assert_eq!(p.providers_file(), root.join("providers.json"));
    assert_eq!(p.workspaces_db(), root.join("workspaces.db"));
    assert_eq!(p.welcome_file(), root.join("welcome.json"));
    assert_eq!(p.jobs(), root.join("jobs"));
    assert_eq!(p.logs(), root.join("logs"));
    assert_eq!(p.spill(), root.join("spill"));
    assert_eq!(p.trash(), root.join("trash"));
    assert_eq!(p.app_settings_file(), root.join("app-settings.json"));
    assert_eq!(
        p.computer_use_settings_file(),
        root.join("computer-use-settings.json")
    );
    assert_eq!(p.stt_settings_file(), root.join("stt-settings.json"));
    assert_eq!(
        p.a2a_task_sessions_file(),
        root.join("a2a_task_sessions.json")
    );
    assert_eq!(p.groups(), root.join("groups"));
    assert_eq!(p.tts_audio(), root.join("audio").join("tts"));
    assert_eq!(p.skill_learning(), root.join("skill-learning"));
    assert_eq!(p.workspaces(), root.join("workspaces"));
}

#[test]
fn for_user_rejects_invalid_uid_fail_closed() {
    let base = std::path::Path::new("/tmp/ava-base");
    assert!(UserPartition::for_user(base, "").is_err()); // 空串
    assert!(UserPartition::for_user(base, "../escape").is_err()); // 父目录
    assert!(UserPartition::for_user(base, "a/b").is_err()); // 分隔符
    assert!(UserPartition::for_user(base, "a b").is_err()); // 空白
    assert!(UserPartition::for_user(base, "a.b").is_err()); // 点（.. 逃逸源头）
    assert!(UserPartition::for_user(base, &"x".repeat(65)).is_err()); // 超长
}

#[test]
fn public_partition_uses_common_root() {
    let base = std::path::Path::new("/tmp/ava-base");
    let p = UserPartition::public(base);
    assert_eq!(p.root(), base, "公共根 = data_dir 原样");
    assert_eq!(p.data_dir(), base);
    assert_eq!(p.uid(), None, "匿名分区不携带 uid");
    assert_eq!(p.projects(), base.join("projects"));
}

#[test]
fn partition_for_dispatches_uid_or_anonymous() {
    let base = std::path::Path::new("/tmp/ava-base");
    assert_eq!(
        UserPartition::partition_for(base, Some(UUID)).unwrap(),
        UserPartition::for_user(base, UUID).unwrap(),
        "Some(uid) 等价 for_user"
    );
    assert_eq!(
        UserPartition::partition_for(base, None).unwrap(),
        UserPartition::public(base),
        "None 等价 public"
    );
    assert!(UserPartition::partition_for(base, Some("../x")).is_err());
}

#[test]
fn list_partitions_returns_anonymous_plus_existing_user_dirs() {
    let base = std::env::temp_dir().join(format!("ava_partition_list_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let users = base.join(crate::transcript::user::USERS_DIR_NAME);
    std::fs::create_dir_all(users.join(UUID)).unwrap();
    std::fs::create_dir_all(users.join(UUID_B)).unwrap();
    // 非法目录名不参与枚举（fail-closed，不读不写）。
    std::fs::create_dir_all(users.join("bad name")).unwrap();

    let parts = UserPartition::list_partitions(&base);
    let roots: Vec<_> = parts.iter().map(|p| p.root().to_path_buf()).collect();
    assert_eq!(
        roots,
        vec![
            base.clone(),
            users.join(UUID_B),
            users.join(UUID),
        ],
        "匿名根 + 合法用户分区（按 uid 排序）"
    );
    assert_eq!(parts[0].uid(), None);
    assert_eq!(parts[1].uid(), Some(UUID_B));

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
#[serial]
fn from_current_follows_process_current_user() {
    let saved = current_user();
    let base = std::path::Path::new("/tmp/ava-base");

    clear_current_user();
    let anon = UserPartition::from_current(base);
    assert_eq!(anon.root(), base, "未登录 → 公共根回退");
    assert_eq!(anon.uid(), None);

    set_current_user(UUID);
    let logged_in = UserPartition::from_current(base);
    assert_eq!(
        logged_in,
        UserPartition::for_user(base, UUID).unwrap(),
        "已登录 → 等价 for_user 构造"
    );

    if let Some(uid) = saved {
        set_current_user(uid);
    } else {
        clear_current_user();
    }
}

#[test]
#[serial]
fn from_current_falls_back_to_public_on_invalid_uid() {
    let saved = current_user();
    let base = std::path::Path::new("/tmp/ava-base");

    set_current_user("../evil");
    let p = UserPartition::from_current(base);
    assert_eq!(p.root(), base, "非法 uid → 告警后回退公共根");
    assert_eq!(p.uid(), None);

    if let Some(uid) = saved {
        set_current_user(uid);
    } else {
        clear_current_user();
    }
}

#[test]
#[serial]
fn from_current_matches_legacy_partition_dir_or() {
    // 派生路径与旧 partition_dir_or 逐字一致（P1 验收断言）。
    let saved = current_user();
    let base = std::path::Path::new("/tmp/ava-base");

    clear_current_user();
    assert_eq!(UserPartition::from_current(base).root(), partition_dir_or(base));

    set_current_user(UUID);
    let p = UserPartition::from_current(base);
    assert_eq!(p.root(), partition_dir_or(base));
    assert_eq!(p.projects(), partition_dir_or(base).join("projects"));
    assert_eq!(
        p.jobs(),
        crate::transcript::user::jobs_dir_or(base),
        "jobs 派生与 jobs_dir_or 一致"
    );
    assert_eq!(
        p.logs(),
        crate::transcript::user::logs_dir_or(base),
        "logs 派生与 logs_dir_or 一致"
    );

    if let Some(uid) = saved {
        set_current_user(uid);
    } else {
        clear_current_user();
    }
}

#[test]
#[serial]
fn partition_root_is_fixed_at_construction() {
    // 核心设计：构造期固定路径，登录/切号不使已捕获的分区漂移。
    let saved = current_user();
    let base = std::path::Path::new("/tmp/ava-base");

    set_current_user(UUID);
    let p = UserPartition::from_current(base);
    let fixed_root = p.root().to_path_buf();

    set_current_user(UUID_B);
    assert_eq!(p.root(), fixed_root, "全局切换后分区路径不漂移");
    assert_eq!(p.uid(), Some(UUID));

    if let Some(uid) = saved {
        set_current_user(uid);
    } else {
        clear_current_user();
    }
}
