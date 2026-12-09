//! `user` — 用户分区目录解析（用户级数据隔离，方案见
//! `ava/docs/ava-server/solutions/user-data-isolation-plan.md`）。
//!
//! 隔离模型（对齐 dsh「单点收口 + 目录即边界」）：
//! - **公共/用户分层**：数据根公共层（[`super::data_dir`]）只承载机器级共享
//!   资产（`mcp.json`、`skills/`、`config.toml`、账号注册表等）；用户私有数据
//!   （会话 transcript、memory、workflow runs、providers、secrets、工作空间、
//!   jobs、logs 等）一律落 `users/<user_id>/` 分区。
//! - **进程级当前用户（已废弃，P6）**：`set_current_user` / `clear_current_user`
//!   等进程级全局 API 仅为兼容保留并标记 `#[deprecated]`；新代码一律显式传
//!   [`super::partition::UserPartition`]（请求级 `Identity` / 座位查询解析）。
//! - **单点收口**：全部用户分区路径由本模块派生函数解析，调用方禁止直拼
//!   `<root>/users/...`。
//! - **fail-closed**：未登录（未绑定当前用户）时派生函数返回
//!   [`UserPathError::NoCurrentUser`]，禁止静默落公共根。

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use super::data_dir;

/// 用户分区层根目录名（`<data_dir>/users/`）。
pub const USERS_DIR_NAME: &str = "users";

/// 用户分区目录解析错误。
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum UserPathError {
    /// 进程未绑定当前用户（未登录）：fail-closed，拒绝解析用户数据目录。
    #[error("当前无登录用户，用户数据目录不可用")]
    NoCurrentUser,
    /// `user_id` 非法（空串 / 超长 / 含白名单外字符）。
    #[error("非法 user_id: {0:?}")]
    InvalidUserId(String),
}

/// 进程级当前用户（登录/切号时原子切换；`None` = 未登录）。
static CURRENT_USER: RwLock<Option<Arc<str>>> = RwLock::new(None);

/// 绑定进程级当前用户（sidecar 登录/切号时调用，原子切换分区）。
///
/// 不在此处校验合法性：`user_id` 来自账号注册表（注册时生成 uuid v4，企业
/// 影子用户复用权威注册中心 id），安全边界统一由解析侧 [`validate_user_id`]
/// 把关——非法 id 在派生时 fail-closed。
#[deprecated(
    note = "P6 去进程级全局化：请显式构造 UserPartition（Identity / SeatSlot 解析）"
)]
pub fn set_current_user(user_id: impl Into<Arc<str>>) {
    *CURRENT_USER
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(user_id.into());
}

/// 解绑当前用户（登出且无其他活跃会话时调用）。
#[deprecated(
    note = "P6 去进程级全局化：请显式构造 UserPartition（Identity / SeatSlot 解析）"
)]
pub fn clear_current_user() {
    *CURRENT_USER
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

/// 当前绑定的 `user_id`（`None` = 未登录）。
#[deprecated(
    note = "P6 去进程级全局化：请改用 AuthService::active_user / SeatSlot 查询"
)]
pub fn current_user() -> Option<Arc<str>> {
    CURRENT_USER
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// `user_id` 白名单校验：仅 `[0-9a-zA-Z_-]`、长度 1..=64。
///
/// 本地注册账号为 uuid v4（小写 hex + 连字符）；企业影子用户复用 square 侧
/// id（外部形态不可控），故白名单放宽至字母/数字/下划线/连字符。核心目标是
/// 杜绝路径逃逸与目录名特殊字符：不含 `.`（`..` 天然不可能）、不含路径分隔符
/// （`/`、`\`）与空白（对齐项目规则 4.6）。
pub fn validate_user_id(user_id: &str) -> Result<(), UserPathError> {
    let valid = !user_id.is_empty()
        && user_id.len() <= 64
        && user_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if valid {
        Ok(())
    } else {
        Err(UserPathError::InvalidUserId(user_id.to_string()))
    }
}

/// 用户分区层根：`<data_dir>/users/`（账号注册表 `accounts.json` 与各用户
/// 分区目录并列）。
pub fn users_root() -> PathBuf {
    data_dir().join(USERS_DIR_NAME)
}

/// 指定用户的分区目录：`<data_dir>/users/<user_id>/`（目录名经白名单校验）。
#[deprecated(note = "P6 去进程级全局化：请改用 UserPartition::for_user")]
pub fn user_data_dir(user_id: &str) -> Result<PathBuf, UserPathError> {
    validate_user_id(user_id)?;
    Ok(users_root().join(user_id))
}

/// 当前用户分区目录（fail-closed：未登录返回 [`UserPathError::NoCurrentUser`]）。
#[deprecated(note = "P6 去进程级全局化：请改用 UserPartition")]
#[allow(deprecated)]
pub fn current_user_dir() -> Result<PathBuf, UserPathError> {
    let user_id = current_user().ok_or(UserPathError::NoCurrentUser)?;
    user_data_dir(&user_id)
}

/// 用户分区根（登录感知 + 公共根回退），**相对传入的 `data_dir` 解析**：
///
/// - 已登录且 id 合法 → `<data_dir>/users/<user_id>/`（用户分区）。
/// - 未登录或 id 非法 → 传入的 `data_dir` 原样返回（公共根回退）。
///
/// 分区根跟随传入 `data_dir` 而非全局 [`data_dir()`]：运行时各调用方统一传
/// 全局 [`data_dir()`]（`<root>/users/<uid>/`），与 [`user_data_dir`] 一致；
/// 测试传临时目录时分区落在临时目录内，进程级 `current_user` 的并发窗口
/// 不会把落盘漂移到真实数据根。
///
/// 回退语义服务于两类合法的无登录态场景：ava-cli（无账号体系，公共层语义）
/// 与 sidecar 启动恢复期（登录发生在 HTTP 请求期，启动装配须能构造服务）。
/// 服务实例据此实现「构造早于登录、操作时动态解析」：每次操作重新调用本函数，
/// 登录/切号后自然跟随用户分区。
///
/// 现委托 [`super::partition::UserPartition::from_current`]（读进程级当前用户），
/// 仅为兼容保留并标记废弃；新代码显式传 `UserPartition`。
#[deprecated(note = "P6 去进程级全局化：请改用 UserPartition::public / for_user")]
#[allow(deprecated)]
pub fn partition_dir_or(data_dir: &Path) -> PathBuf {
    super::partition::UserPartition::from_current(data_dir)
        .root()
        .to_path_buf()
}

/// 匿名 / 公共根分区（显式化构造，去进程级化目标形态）：`data_dir` 原样返回，
/// 不读进程级当前用户。供公共端点 / 机器级数据访问显式声明归属（对应
/// [`super::partition::UserPartition::public`]）。
pub fn anonymous_partition_dir(data_dir: &Path) -> PathBuf {
    super::partition::UserPartition::public(data_dir)
        .root()
        .to_path_buf()
}

/// 显式 uid 版本的 [`partition_dir_or`]：`Some(uid)` → 分区根（非法 uid
/// 告警回退公共根，与 [`partition_dir_or`] 同语义），`None` → 匿名公共根。
/// 供尚未迁移到 `UserPartition` 值类型的调用点显式传参（去进程级化 P3
/// 过渡形态；P6 审计后与 [`partition_dir_or`] 一同收口）。
pub fn partition_dir_for(data_dir: &Path, uid: Option<&str>) -> PathBuf {
    match uid {
        Some(uid) => match super::partition::UserPartition::for_user(data_dir, uid) {
            Ok(partition) => partition.root().to_path_buf(),
            Err(e) => {
                tracing::warn!(error = %e, "用户 id 非法，回退公共根");
                data_dir.to_path_buf()
            }
        },
        None => data_dir.to_path_buf(),
    }
}

// ---- 用户分区派生路径（fail-closed；调用方不得绕过本节直拼路径）----

/// 当前用户的项目根：`<user_dir>/projects/`（会话 transcript / memory /
/// workflow runs / 项目 settings 等按工作区目录键隔离落盘）。
#[deprecated(note = "P6 去进程级全局化：请改用 UserPartition::projects")]
#[allow(deprecated)]
pub fn projects_dir() -> Result<PathBuf, UserPathError> {
    Ok(current_user_dir()?.join("projects"))
}

/// 当前用户的后台任务输出根：`<user_dir>/jobs/`（ava-toolkit settle 转存）。
#[deprecated(note = "P6 去进程级全局化：请改用 UserPartition::jobs")]
#[allow(deprecated)]
pub fn jobs_dir() -> Result<PathBuf, UserPathError> {
    Ok(current_user_dir()?.join("jobs"))
}

/// 当前用户的运行日志根：`<user_dir>/logs/`（ava-server）。
#[deprecated(note = "P6 去进程级全局化：请改用 UserPartition::logs")]
#[allow(deprecated)]
pub fn logs_dir() -> Result<PathBuf, UserPathError> {
    Ok(current_user_dir()?.join("logs"))
}

/// 当前用户的供应商配置：`<user_dir>/providers.json`（不含密钥）。
#[deprecated(note = "P6 去进程级全局化：请改用 UserPartition::providers_file")]
#[allow(deprecated)]
pub fn providers_file() -> Result<PathBuf, UserPathError> {
    Ok(current_user_dir()?.join("providers.json"))
}

/// 当前用户的密钥存储：`<user_dir>/secrets.json`（权限须受限）。
#[deprecated(note = "P6 去进程级全局化：请改用 UserPartition::secrets_file")]
#[allow(deprecated)]
pub fn secrets_file() -> Result<PathBuf, UserPathError> {
    Ok(current_user_dir()?.join("secrets.json"))
}

/// 当前用户的工作空间注册表：`<user_dir>/workspaces.db`。
#[deprecated(note = "P6 去进程级全局化：请改用 UserPartition::workspaces_db")]
#[allow(deprecated)]
pub fn workspaces_db() -> Result<PathBuf, UserPathError> {
    Ok(current_user_dir()?.join("workspaces.db"))
}

/// 后台任务输出根（登录感知 + 公共根回退）：登录时 `<user_dir>/jobs/`，
/// 未登录时 `<data_dir>/jobs/`（与 [`partition_dir_or`] 同语义）。
#[deprecated(note = "P6 去进程级全局化：请改用 UserPartition::jobs")]
#[allow(deprecated)]
pub fn jobs_dir_or(data_dir: &Path) -> PathBuf {
    partition_dir_or(data_dir).join("jobs")
}

/// 运行日志根（登录感知 + 公共根回退）：登录时 `<user_dir>/logs/`，
/// 未登录时 `<data_dir>/logs/`（与 [`partition_dir_or`] 同语义）。
#[deprecated(note = "P6 去进程级全局化：请改用 UserPartition::logs")]
#[allow(deprecated)]
pub fn logs_dir_or(data_dir: &Path) -> PathBuf {
    partition_dir_or(data_dir).join("logs")
}

#[cfg(test)]
#[path = "user_tests.rs"]
mod tests;
