//! `partition` — 用户分区上下文值类型（去进程级化基座，方案见
//! `ava/docs/ava-server/solutions/ava-server-de-process-globalization-plan.md`）。
//!
//! [`UserPartition`] 把「分区归属」（uid + 数据根）在**构造期**一次性解析为
//! 绝对路径并固定，运行期不可变。调用方持有 `&UserPartition` / `Arc<UserPartition>`
//! 显式传递，替代「调用瞬间读进程级 `CURRENT_USER` 全局」：
//!
//! - **构造期固定**（对齐 dsh session-persistence 构造期 resolve）：`root` 在
//!   构造时算好，后续派生只做 `join`，不再回查全局——后台任务捕获分区后，
//!   登录/切号不会使其漂移。
//! - **校验型入口**（对齐 codex `AbsolutePathBuf`）：[`UserPartition::for_user`]
//!   是唯一的用户分区构造入口，内部强制 [`validate_user_id`]；`root` 私有 +
//!   派生方法收口，调用侧无法用未校验 uid 拼路径。
//! - **双态显式**：登录用户分区（[`UserPartition::for_user`]）与匿名/公共根
//!  回退（[`UserPartition::public`]）是两个显式构造，语义清晰可审计；
//!   [`UserPartition::from_current`] 为**已废弃**的过渡适配（读进程级当前用户），
//!   新代码不得使用（P6 起 ava-server 调用点清零）。
//!
//! 派生路径与 [`super::user`] 的既有函数逐字一致（P1 验收断言），落盘布局零改动。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::user::{validate_user_id, UserPathError, USERS_DIR_NAME};

/// 一次数据访问的分区上下文：构造期固定绝对路径，运行期不可变。
///
/// 克隆 / `Arc` 共享均安全（路径已固定，不含任何进程级状态引用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserPartition {
    /// 全局数据根（显式传入；测试可传临时目录）。
    data_dir: PathBuf,
    /// 分区根：用户分区 `<data_dir>/users/<uid>/` 或公共根 `<data_dir>`。
    root: PathBuf,
    /// 分区归属用户（`None` = 匿名 / 公共根）。
    uid: Option<Arc<str>>,
}

impl UserPartition {
    /// 指定用户分区（唯一对外用户构造入口）。
    ///
    /// `uid` 经 [`validate_user_id`] 白名单校验，非法即 `Err`（fail-closed，
    /// 禁止静默落公共根）。
    pub fn for_user(data_dir: &Path, uid: &str) -> Result<Self, UserPathError> {
        validate_user_id(uid)?;
        Ok(Self {
            data_dir: data_dir.to_path_buf(),
            root: data_dir.join(USERS_DIR_NAME).join(uid),
            uid: Some(Arc::from(uid)),
        })
    }

    /// 匿名 / 公共根分区（ava-cli 无账号体系、sidecar 启动恢复期、未登录
    /// 公共端点）。
    pub fn public(data_dir: &Path) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            root: data_dir.to_path_buf(),
            uid: None,
        }
    }

    /// 显式 uid 构造（测试 / 尚未持有 `Identity` 的调用点用）：`Some(uid)` 走
    /// [`Self::for_user`]，`None` 走 [`Self::public`]。P3 起测试以
    /// `UserPartition::partition_for(temp_dir, Some("uid-a"))` 显式传参，
    /// 替代 `set_current_user` 全局赋值（测试禁残留全局赋值，否则仍绿但
    /// 未验证分区）。
    pub fn partition_for(data_dir: &Path, uid: Option<&str>) -> Result<Self, UserPathError> {
        match uid {
            Some(uid) => Self::for_user(data_dir, uid),
            None => Ok(Self::public(data_dir)),
        }
    }

    /// 过渡适配（已废弃，P6）：读进程级当前用户构造分区（未登录回退公共根）。
    ///
    /// 行为与 [`super::user::partition_dir_or`] 逐字一致（含非法 uid 告警回退）。
    /// 新代码一律显式构造 [`Self::for_user`] / [`Self::public`]（请求级
    /// `Identity` 或座位查询解析），不得依赖进程级全局。
    #[deprecated(
        note = "P6 去进程级全局化：请改用 UserPartition::for_user / public（Identity / SeatSlot 解析）"
    )]
    #[allow(deprecated)]
    pub fn from_current(data_dir: &Path) -> Self {
        match super::user::current_user() {
            Some(user_id) => match Self::for_user(data_dir, &user_id) {
                Ok(partition) => partition,
                Err(e) => {
                    // uid 来自账号注册表（注册/登录侧保证合法），非法属于编程
                    // 错误：告警后按未登录回退，不阻断服务。
                    tracing::warn!(error = %e, "当前用户 id 非法，回退公共根");
                    Self::public(data_dir)
                }
            },
            None => Self::public(data_dir),
        }
    }

    /// 分区归属用户（`None` = 匿名 / 公共根）。
    pub fn uid(&self) -> Option<&str> {
        self.uid.as_deref()
    }

    /// 分区根目录。
    ///
    /// 供「以根目录整体移交」的存储构造使用（`SessionStore`、`ArchiveStore`）；
    /// 用户私有路径的**具名派生**一律走下方方法，禁止在调用方 `root().join(..)`
    /// 自行拼装新语义路径（新增具名派生进本模块）。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 全局数据根（构造时显式传入的那份）。
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// 项目根：`<root>/projects/`（会话 transcript / memory / workflow runs /
    /// 项目 settings 等按工作区目录键隔离落盘）。
    pub fn projects(&self) -> PathBuf {
        self.root.join("projects")
    }

    /// 用户工作空间数据库：`<root>/user.db`。
    pub fn user_db(&self) -> PathBuf {
        self.root.join("user.db")
    }

    /// 会话元数据索引：`<root>/sessions_meta.json`。
    pub fn sessions_meta(&self) -> PathBuf {
        self.root.join("sessions_meta.json")
    }

    /// 密钥存储：`<root>/secrets.json`（权限须受限）。
    pub fn secrets_file(&self) -> PathBuf {
        self.root.join("secrets.json")
    }

    /// 密钥加密子目录：`<root>/keys/`。
    pub fn secrets_keys_dir(&self) -> PathBuf {
        self.root.join("keys")
    }

    /// 供应商配置：`<root>/providers.json`（不含密钥）。
    pub fn providers_file(&self) -> PathBuf {
        self.root.join("providers.json")
    }

    /// 工作空间注册表：`<root>/workspaces.db`。
    pub fn workspaces_db(&self) -> PathBuf {
        self.root.join("workspaces.db")
    }

    /// 欢迎页状态：`<root>/welcome.json`。
    pub fn welcome_file(&self) -> PathBuf {
        self.root.join("welcome.json")
    }

    /// 后台任务输出根：`<root>/jobs/`（ava-toolkit settle 转存）。
    pub fn jobs(&self) -> PathBuf {
        self.root.join("jobs")
    }

    /// 运行日志根：`<root>/logs/`。
    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }

    /// sidechain spill 根：`<root>/spill/`（按 owner 会话分目录）。
    pub fn spill(&self) -> PathBuf {
        self.root.join("spill")
    }

    /// 会话回收站：`<root>/trash/`。
    pub fn trash(&self) -> PathBuf {
        self.root.join("trash")
    }

    /// 客户端通用设置：`<root>/app-settings.json`。
    pub fn app_settings_file(&self) -> PathBuf {
        self.root.join("app-settings.json")
    }

    /// computer-use 设置：`<root>/computer-use-settings.json`。
    pub fn computer_use_settings_file(&self) -> PathBuf {
        self.root.join("computer-use-settings.json")
    }

    /// CUA 每应用授权（per-app consent）：`<root>/cua-consents.json`。
    pub fn cua_consents_file(&self) -> PathBuf {
        self.root.join("cua-consents.json")
    }

    /// 语音输入（STT）设置：`<root>/stt-settings.json`（本地模型目录仍为
    /// 机器级共享的 `<data_dir>/stt/models`）。
    pub fn stt_settings_file(&self) -> PathBuf {
        self.root.join("stt-settings.json")
    }

    /// A2A 任务会话索引：`<root>/a2a_task_sessions.json`。
    pub fn a2a_task_sessions_file(&self) -> PathBuf {
        self.root.join("a2a_task_sessions.json")
    }

    /// 群组存储根：`<root>/groups/`。
    pub fn groups(&self) -> PathBuf {
        self.root.join("groups")
    }

    /// TTS 音频输出根：`<root>/audio/tts/`。
    pub fn tts_audio(&self) -> PathBuf {
        self.root.join("audio").join("tts")
    }

    /// 技能学习数据根：`<root>/skill-learning/`。
    pub fn skill_learning(&self) -> PathBuf {
        self.root.join("skill-learning")
    }

    /// 默认工作区根：`<root>/workspaces/`（首次启动创建默认工作区）。
    pub fn workspaces(&self) -> PathBuf {
        self.root.join("workspaces")
    }

    /// 枚举数据根下的全部分区（匿名公共根 + 已存在的用户分区）。
    ///
    /// 供启动期 GC 等**无请求上下文**的维护任务使用：只扫描 `<data_dir>/users/`
    /// 一层，目录名一律经 [`validate_user_id`] 校验，非法目录忽略（不参与读写）。
    pub fn list_partitions(data_dir: &Path) -> Vec<Self> {
        let mut partitions = vec![Self::public(data_dir)];
        let users_root = data_dir.join(USERS_DIR_NAME);
        let Ok(entries) = std::fs::read_dir(&users_root) else {
            return partitions;
        };
        let mut uids: Vec<String> = entries
            .filter_map(Result::ok)
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .filter_map(|e| e.file_name().to_str().and_then(|n| validate_user_id(n).ok().map(|()| n.to_string())))
            .collect();
        uids.sort();
        partitions.extend(uids.iter().filter_map(|uid| Self::for_user(data_dir, uid).ok()));
        partitions
    }
}

#[cfg(test)]
#[path = "partition_tests.rs"]
mod tests;
