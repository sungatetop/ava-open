//! `seat` — 常驻单例组件的座位归属（P5 座位显式化，方案 §3.5）。
//!
//! butler 宿主、心跳、文件监听、渠道入站等是**单实例常驻组件**，历史上隐式
//! 依赖进程级当前用户（「一个进程一个用户」）。[`SeatOwner`] 在装配期把
//! 「本进程服务哪个席位」一次性固定下来：uid 与 [`UserPartition`] 都随座位
//! 显式传递，组件内部不再读全局。
//!
//! 座位组件在**未登录**时不启动（sidecar 启动早于登录），登录成功后才绑定
//! 座位——不允许启动时猜测 uid，也不允许绑定空座位。

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use ava_harness::transcript::UserPartition;

/// 常驻单例组件的座位归属：`uid` 与已固定的用户分区。
///
/// 构造即校验（uid 非法 fail-closed），运行期不可变；`Arc` 共享给各常驻组件。
/// `active` 标记该座位是否仍为当前座位：切号/登出时置 `false`，常驻循环据此
/// 退出，避免旧座位的后台任务在新用户登录后继续读写旧分区。
#[derive(Debug)]
pub struct SeatOwner {
    uid: Arc<str>,
    partition: Arc<UserPartition>,
    active: AtomicBool,
    /// butler 是否已完成装配（仅成功置位，失败可在默认模型配置后重试）。
    pub(crate) butler_activated: AtomicBool,
    /// 座位级 butler 装配互斥，避免登录回调与模型更新并发挂重复后台任务。
    pub(crate) butler_activation_lock: tokio::sync::Mutex<()>,
    /// 最近一次装配失败原因（成功装配后清空；供发现端点透出给前端——
    /// UX 评审 P0-1：激活失败此前仅写日志，前端无从区分「未配置模型」
    /// 与「装配故障」，用户被困「尚未就绪」循环）。
    activation_error: RwLock<Option<String>>,
}

impl SeatOwner {
    /// 绑定座位：`uid` 经 [`UserPartition::for_user`] 校验并固定分区路径。
    ///
    /// 非法 uid 返回 `Err`（不静默回退公共根——座位组件只服务登录用户，
    /// 回退会让 butler 数据落公共根，属跨分区污染）。
    pub fn new(data_dir: &Path, uid: &str) -> Result<Arc<Self>, String> {
        let partition = UserPartition::for_user(data_dir, uid).map_err(|e| e.to_string())?;
        Ok(Arc::new(Self {
            uid: Arc::from(uid),
            partition: Arc::new(partition),
            active: AtomicBool::new(true),
            butler_activated: AtomicBool::new(false),
            butler_activation_lock: tokio::sync::Mutex::new(()),
            activation_error: RwLock::new(None),
        }))
    }

    /// 座位归属用户 id。
    pub fn uid(&self) -> &str {
        &self.uid
    }

    /// 座位分区（常驻组件的全部落盘与查询都走它）。
    pub fn partition(&self) -> &UserPartition {
        &self.partition
    }

    /// 请求分区是否属于本座位（座位级端点的 409 判定）。
    pub fn is_seat(&self, partition: &UserPartition) -> bool {
        partition.uid() == Some(self.uid())
    }

    /// 座位是否仍为当前座位（常驻循环每轮检查，切号/登出后退出）。
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    /// 最近一次 butler 装配失败原因（成功装配后清空；发现端点透出给前端）。
    pub fn activation_error(&self) -> Option<String> {
        self.activation_error
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// 记录/清除装配失败原因（`None` 为成功装配后的清除）。
    pub(crate) fn set_activation_error(&self, reason: Option<String>) {
        *self
            .activation_error
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = reason;
    }

    fn deactivate(&self) {
        self.active.store(false, Ordering::Relaxed);
    }
}

/// 进程内唯一的「当前座位」槽：登录成功后绑定，切号/登出时替换。
///
/// 组件装配时持有该槽而非进程级当前用户——读取座位是显式的，且未登录时
/// 返回 `None`（调用方 fail-closed，不猜测 uid、不绑定空座位）。
#[derive(Debug, Default)]
pub struct SeatSlot {
    current: RwLock<Option<Arc<SeatOwner>>>,
}

impl SeatSlot {
    /// 创建空槽（未登录：无常驻座位）。
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// 当前座位快照（未登录/已登出为 `None`）。
    pub fn current(&self) -> Option<Arc<SeatOwner>> {
        self.current
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// 当前座位 uid（未登录为 `None`；供分区感知容器做键控比较）。
    pub fn uid(&self) -> Option<Arc<str>> {
        self.current().map(|seat| Arc::from(seat.uid()))
    }

    /// 绑定当前座位；返回**是否发生席位变更**（调用方据此决定是否装配常驻链）。
    ///
    /// 同 uid 重复登录不更换座位实例（保留既有常驻循环）；uid 变化或登出时
    /// 旧座位置为 inactive，让旧循环自然退出。
    pub fn bind(&self, seat: Option<Arc<SeatOwner>>) -> bool {
        let mut guard = self
            .current
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let old_uid = guard.as_ref().map(|s| s.uid().to_string());
        let new_uid = seat.as_ref().map(|s| s.uid().to_string());
        if old_uid == new_uid {
            // 同席位（含登出后仍为 None）：保持原实例，避免重启常驻循环。
            return false;
        }
        if let Some(prev) = guard.as_ref() {
            prev.deactivate();
        }
        *guard = seat;
        true
    }

    /// 请求期分区解析：座位分区；未登录回退公共根。
    ///
    /// 只用于请求期装配（运行中的常驻组件一律用 [`SeatSlot::current`] 并
    /// fail-closed），未登录时落公共根与既有行为一致。
    pub fn partition_or_public(&self, data_dir: &Path) -> UserPartition {
        self.current()
            .map(|seat| seat.partition().clone())
            .unwrap_or_else(|| UserPartition::public(data_dir))
    }

    /// 请求分区是否属于当前座位（座位级端点 409 判定；未绑定即 false）。
    pub fn is_seat(&self, partition: &UserPartition) -> bool {
        self.current().is_some_and(|seat| seat.is_seat(partition))
    }
}

#[cfg(test)]
#[path = "seat_tests.rs"]
mod tests;
