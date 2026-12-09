//! Computer Use 开关配置存储（P3.5：按用户分区键控）。
//!
//! 持久化到用户分区的 `computer-use-settings.json`（`<data_dir>/users/<uid>/`；
//! 匿名/公共分区即数据根目录），记录 `{ "enabled": bool }`（默认 `false`，
//! 安全第一）。`build_registry` 依据它决定是否向**子智能体注册表**注入
//! `computer` 原子工具——关闭时 `computer-use` 子智能体（经 `SpawnAgent` 派发）
//! 无法执行桌面操作，委派能力随之失效。
//! 注意：主会话注册表的 `computer` 原子工具（main.rs `sessions_extra_native`）
//! 目前无条件注册，权限审批仍生效。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

use ava_harness::transcript::UserPartition;
use serde::{Deserialize, Serialize};

use crate::app_settings::{partition_read_path, write_partition_file};
use crate::seat::SeatSlot;

/// 分区开关缓存：uid → 开关状态（`None` = 匿名公共根）。
type SettingsCache = Arc<RwLock<HashMap<Option<Arc<str>>, Arc<Mutex<ComputerUseConfig>>>>>;

/// Computer Use 开关配置存储。
///
/// 构造期不读盘；分区开关在首次访问时惰性加载。`Arc` 缓存使克隆共享同一
/// 状态。无分区参数的旧方法为过渡包装（按进程级当前分区），P6 删。
#[derive(Clone)]
pub struct ComputerUseSettings {
    /// 全局数据根（公共根语义）：过渡包装与 legacy 只读回退据此解析路径。
    data_dir: PathBuf,
    /// 座位槽（过渡包装的分区来源；未登录回退公共根）。
    seat: Arc<SeatSlot>,
    /// 分区 uid → 开关状态；惰性加载。
    cache: SettingsCache,
}

/// 落盘配置结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ComputerUseConfig {
    #[serde(default)]
    enabled: bool,
}

impl ComputerUseSettings {
    /// 构造存储（不读盘：分区开关在首次访问时惰性加载）。
    pub fn new(data_dir: &std::path::Path, seat: Arc<SeatSlot>) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            seat,
            cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// 取分区开关状态（惰性加载：用户分区文件缺失时回退公共根遗留文件）。
    fn state_in(&self, partition: &UserPartition) -> Arc<Mutex<ComputerUseConfig>> {
        let key: Option<Arc<str>> = partition.uid().map(Arc::from);
        let cached = self
            .cache
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key)
            .map(Arc::clone);
        if let Some(state) = cached {
            return state;
        }
        // 读锁须在取写锁前释放，否则同一线程读后写会死锁。
        let mut cache = self
            .cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = partition_read_path(
            &self.data_dir,
            partition,
            UserPartition::computer_use_settings_file,
        );
        Arc::clone(cache.entry(key).or_insert_with(|| {
            Arc::new(Mutex::new(ComputerUseConfig {
                enabled: load_enabled(&path),
            }))
        }))
    }

    /// 指定分区当前是否启用 Computer Use。
    pub fn enabled_in(&self, partition: &UserPartition) -> bool {
        self.state_in(partition)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .enabled
    }

    /// 过渡包装（P6 删）：按座位分区（未登录回退公共根），内部走 [`Self::enabled_in`]。
    pub fn enabled(&self) -> bool {
        self.enabled_in(&self.seat.partition_or_public(&self.data_dir))
    }

    /// 设置指定分区的启用状态并落盘（落分区自身文件，自动建父目录）。
    pub fn set_enabled_in(&self, partition: &UserPartition, enabled: bool) -> Result<bool, String> {
        let config = ComputerUseConfig { enabled };
        let json = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?;
        write_partition_file(&partition.computer_use_settings_file(), &json)?;
        *self
            .state_in(partition)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = config;
        Ok(enabled)
    }

    /// 过渡包装（P6 删）：按座位分区（未登录回退公共根），内部走 [`Self::set_enabled_in`]。
    pub fn set_enabled(&self, enabled: bool) -> Result<bool, String> {
        self.set_enabled_in(&self.seat.partition_or_public(&self.data_dir), enabled)
    }
}

/// 读取落盘 enabled（文件不存在或解析失败时默认 false）。
fn load_enabled(path: &std::path::Path) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<ComputerUseConfig>(&s).ok())
        .map(|c| c.enabled)
        .unwrap_or(false)
}

#[cfg(test)]
#[path = "computer_use_tests.rs"]
mod tests;
