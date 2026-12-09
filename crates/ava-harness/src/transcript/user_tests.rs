//! `user` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

// 本模块专门覆盖已废弃的进程级 API（回归保护），允许 deprecated 调用。
#![allow(deprecated)]

use super::*;
use serial_test::serial;

/// 触碰进程级 `CURRENT_USER` 全局状态的测试串行执行，避免相互污染。
/// 各测试先保存旧值、结束时恢复，不影响其他模块测试。
const UUID: &str = "d3b07384-d9a0-4c62-8b40-2f5c8a1b9e77";

#[test]
fn validate_user_id_accepts_uuid_and_safe_chars() {
    assert_eq!(validate_user_id(UUID), Ok(()));
    assert_eq!(validate_user_id("sq-1"), Ok(()));
    assert_eq!(validate_user_id("square_user_01"), Ok(()));
    assert_eq!(validate_user_id(&"x".repeat(64)), Ok(()));
}

#[test]
fn validate_user_id_rejects_escape_and_special_chars() {
    assert!(validate_user_id("").is_err()); // 空串
    assert!(validate_user_id("../escape").is_err()); // 父目录
    assert!(validate_user_id(r"C:\Users").is_err()); // 绝对路径（冒号/反斜杠）
    assert!(validate_user_id("a/b").is_err()); // 分隔符
    assert!(validate_user_id("a b").is_err()); // 空白
    assert!(validate_user_id("a.b").is_err()); // 点（.. 逃逸源头）
    assert!(validate_user_id("中文").is_err()); // 非 ASCII
    assert!(validate_user_id(&"x".repeat(65)).is_err()); // 超长
    assert_eq!(
        validate_user_id("../escape"),
        Err(UserPathError::InvalidUserId("../escape".into()))
    );
}

#[test]
fn user_data_dir_places_partition_under_users_root() {
    assert_eq!(
        user_data_dir(UUID).unwrap(),
        users_root().join(UUID),
        "分区目录 = <data_dir>/users/<user_id>"
    );
}

#[test]
#[serial]
fn derived_paths_are_fail_closed_without_current_user() {
    let saved = current_user();
    clear_current_user();
    assert_eq!(current_user_dir(), Err(UserPathError::NoCurrentUser));
    assert_eq!(projects_dir(), Err(UserPathError::NoCurrentUser));
    assert_eq!(jobs_dir(), Err(UserPathError::NoCurrentUser));
    assert_eq!(logs_dir(), Err(UserPathError::NoCurrentUser));
    assert_eq!(providers_file(), Err(UserPathError::NoCurrentUser));
    assert_eq!(secrets_file(), Err(UserPathError::NoCurrentUser));
    assert_eq!(workspaces_db(), Err(UserPathError::NoCurrentUser));
    // 恢复全局状态，不污染其他测试。
    if let Some(uid) = saved {
        set_current_user(uid);
    }
}

#[test]
#[serial]
fn derived_paths_resolve_under_current_user_partition() {
    let saved = current_user();
    set_current_user(UUID);
    let dir = current_user_dir().unwrap();
    assert_eq!(dir, users_root().join(UUID));
    assert_eq!(projects_dir().unwrap(), dir.join("projects"));
    assert_eq!(jobs_dir().unwrap(), dir.join("jobs"));
    assert_eq!(logs_dir().unwrap(), dir.join("logs"));
    assert_eq!(providers_file().unwrap(), dir.join("providers.json"));
    assert_eq!(secrets_file().unwrap(), dir.join("secrets.json"));
    assert_eq!(workspaces_db().unwrap(), dir.join("workspaces.db"));
    if let Some(uid) = saved {
        set_current_user(uid);
    } else {
        clear_current_user();
    }
}

#[test]
#[serial]
fn invalid_current_user_fails_closed_on_resolution() {
    // set 侧不校验（信任来源），解析侧统一把关：非法 id fail-closed 报 InvalidUserId。
    let saved = current_user();
    set_current_user("../evil");
    assert_eq!(
        current_user_dir(),
        Err(UserPathError::InvalidUserId("../evil".into()))
    );
    if let Some(uid) = saved {
        set_current_user(uid);
    } else {
        clear_current_user();
    }
}

#[test]
#[serial]
fn partition_dir_or_falls_back_to_common_root_without_login() {
    let saved = current_user();
    clear_current_user();
    let base = std::path::Path::new("/tmp/ava-base");
    assert_eq!(partition_dir_or(base), base, "未登录 → 公共根原样返回");
    if let Some(uid) = saved {
        set_current_user(uid);
    }
}

#[test]
#[serial]
fn partition_dir_or_resolves_user_partition_when_logged_in() {
    let saved = current_user();
    set_current_user(UUID);
    let base = std::path::Path::new("/tmp/ava-base");
    assert_eq!(
        partition_dir_or(base),
        base.join(USERS_DIR_NAME).join(UUID),
        "已登录 → <data_dir>/users/<user_id>（相对传入 data_dir 解析）"
    );
    if let Some(uid) = saved {
        set_current_user(uid);
    } else {
        clear_current_user();
    }
}
