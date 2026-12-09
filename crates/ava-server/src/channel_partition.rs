//! 用户分区感知的渠道持久化状态（channels.json / channel_bindings.json）。
//!
//! 落盘分区由**座位槽**（[`SeatSlot`]）显式给出：构造早于登录（未登录落公共根），
//! 登录/切号后 `ensure_partition` 对比座位 uid 自动从新分区重载——杜绝跨账号
//! 读到他人渠道连接与会话绑定（渠道接入的用户隔离边界）。这里不读进程级
//! `current_user`，分区来源与常驻组件一致。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ava_channel::adapter::ChannelConfig as ChannelConfigFile;
use ava_channel::binding::SessionBinding;
use ava_harness::transcript::user::partition_dir_for;

use crate::seat::SeatSlot;

/// 渠道配置落盘文件名（非敏感字段）。
pub(crate) const CHANNELS_CONFIG_FILE: &str = "channels.json";
/// 会话绑定映射落盘文件名。
pub(crate) const CHANNELS_BINDING_FILE: &str = "channel_bindings.json";

/// 读取落盘渠道配置（不存在或解析失败时返回空配置）。
fn load_config(path: &Path) -> ChannelConfigFile {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<ChannelConfigFile>(&s).ok())
        .unwrap_or_default()
}

/// 用户分区感知的渠道配置容器（channels.json）。
pub(crate) struct PartitionConfig {
    data_root: PathBuf,
    /// 座位槽（分区来源；未登录回退公共根）。
    seat: Arc<SeatSlot>,
    loaded_for: Option<Arc<str>>,
    /// 当前分区加载的配置快照（写入方直接改此字段后经 [`Self::path`] 落盘）。
    pub(crate) config: ChannelConfigFile,
}

impl PartitionConfig {
    /// 从当前座位分区装载（构造早于登录：未登录回退公共根）。
    pub(crate) fn new(data_root: &Path, seat: Arc<SeatSlot>) -> Self {
        let loaded_for = seat.uid();
        let config = load_config(
            &partition_dir_for(data_root, loaded_for.as_deref()).join(CHANNELS_CONFIG_FILE),
        );
        Self {
            data_root: data_root.to_path_buf(),
            seat,
            loaded_for,
            config,
        }
    }

    /// 座位变化时从新分区重载；返回是否发生了重载（调用方据此重建适配器）。
    pub(crate) fn ensure_partition(&mut self) -> bool {
        let uid = self.seat.uid();
        if uid == self.loaded_for {
            return false;
        }
        self.loaded_for = uid;
        self.config = load_config(&self.path());
        true
    }

    /// 在持锁状态下完成「分区检查 → 修改 → 落盘」。
    ///
    /// 三步必须处于同一临界区：若先 `config()` 取出快照、改完再重新加锁写入，
    /// 中间发生的座位切换会让旧用户的改动落进新用户分区。`apply` 返回 `false`
    /// 表示无需变更（如目标渠道未配置），此时不写盘。
    ///
    /// 返回是否实际写入了配置。
    pub(crate) fn update_and_save(
        &mut self,
        apply: impl FnOnce(&mut ChannelConfigFile) -> bool,
    ) -> bool {
        self.ensure_partition();
        if !apply(&mut self.config) {
            return false;
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.config) {
            if let Err(e) = std::fs::write(self.path(), json) {
                tracing::warn!(%e, "channels: persist config failed");
                return false;
            }
        }
        true
    }

    /// 当前分区的 channels.json 落盘路径。
    pub(crate) fn path(&self) -> PathBuf {
        self.partition_dir().join(CHANNELS_CONFIG_FILE)
    }

    /// 当前分区根（适配器内部派生文件——如钉钉去重缓存——按此落用户分区）。
    pub(crate) fn partition_dir(&self) -> PathBuf {
        partition_dir_for(&self.data_root, self.loaded_for.as_deref())
    }
}

/// 用户分区感知的会话绑定容器：包装纯数据 [`SessionBinding`]（ava-channel
/// 不感知分区，路径由本层注入），座位变化时重载绑定映射。
///
/// 方法均先做分区检查再操作；持有方统一经 `Arc<Mutex<_>>` 访问。
pub(crate) struct PartitionBindings {
    data_root: PathBuf,
    /// 座位槽（分区来源；未登录回退公共根）。
    seat: Arc<SeatSlot>,
    loaded_for: Option<Arc<str>>,
    inner: SessionBinding,
}

impl PartitionBindings {
    /// 从当前座位分区装载（构造早于登录：未登录回退公共根）。
    pub(crate) fn new(data_root: &Path, seat: Arc<SeatSlot>) -> Self {
        let loaded_for = seat.uid();
        let inner = SessionBinding::load(
            partition_dir_for(data_root, loaded_for.as_deref()).join(CHANNELS_BINDING_FILE),
        );
        Self {
            data_root: data_root.to_path_buf(),
            seat,
            loaded_for,
            inner,
        }
    }

    /// 座位变化时从新分区重载；返回是否发生了重载。
    pub(crate) fn ensure_partition(&mut self) -> bool {
        let uid = self.seat.uid();
        if uid == self.loaded_for {
            return false;
        }
        self.loaded_for = uid;
        self.inner = SessionBinding::load(self.path());
        true
    }

    /// 当前分区的 channel_bindings.json 落盘路径。
    pub(crate) fn path(&self) -> PathBuf {
        partition_dir_for(&self.data_root, self.loaded_for.as_deref()).join(CHANNELS_BINDING_FILE)
    }

    /// 查询外部会话键绑定的 ava 会话 ID（owned：避免跨 guard 借用）。
    pub(crate) fn get(&mut self, session_key: &str) -> Option<String> {
        self.ensure_partition();
        self.inner.get(session_key).map(str::to_string)
    }

    /// 反查 ava 会话 ID 对应的外部会话键（见 [`SessionBinding::key_for_session`]）。
    pub(crate) fn key_for_session(&mut self, session_id: &str) -> Option<String> {
        self.ensure_partition();
        self.inner.key_for_session(session_id).map(str::to_string)
    }

    /// 建立（或更新）绑定并落盘到当前分区。
    pub(crate) fn bind(&mut self, session_key: &str, session_id: &str) {
        self.ensure_partition();
        self.inner.bind(session_key, session_id);
    }

    /// 解除绑定并落盘到当前分区。
    pub(crate) fn unbind(&mut self, session_key: &str) {
        self.ensure_partition();
        self.inner.unbind(session_key);
    }
}

#[cfg(test)]
#[path = "channel_partition_tests.rs"]
mod tests;
