//! Computer Use 开关配置存储（P3.5：按用户分区键控）。
//!
//! 持久化到用户分区的 `computer-use-settings.json`（`<data_dir>/users/<uid>/`；
//! 匿名/公共分区即数据根目录），记录
//! `{ "enabled": bool, "system_input_enabled": bool, "preview_enabled": bool }`
//! （`enabled`/`system_input_enabled` 默认 `false`，安全第一，见 ADR-002；
//! `preview_enabled` 默认 `true`——预览仅展示已授权命中窗口的画面，不产生
//! 输入，见 ADR-015 D9）。`build_registry` 依据 `enabled`
//! 决定是否向**子智能体注册表**注入 `computer` 原子工具——关闭时 `computer-use`
//! 子智能体（经 `SpawnAgent` 派发）无法执行桌面操作，委派能力随之失效。
//! 主会话 `computer` 原子工具（main.rs `sessions_extra_native`）同样跟随 `enabled`
//! 注册；`system_input_enabled` 进一步门控键鼠类 action（截图/等待不受限），
//! 由 `computer_tool` 在每次动作前经注入的开关查询实时读取。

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

/// 落盘配置结构（`enabled`/`system_input_enabled` 缺失按 `false` 解析，
/// `preview_enabled` 缺失按 `true` 解析，旧文件自然升级；文件本身缺失/
/// 解析失败时按 [`ComputerUseConfig::default`] 兜底）。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ComputerUseConfig {
    /// 是否暴露 Computer Use 工具面（`computer` 原子工具注册与否）。
    #[serde(default)]
    enabled: bool,
    /// 是否允许系统级键鼠注入（`computer` 的键鼠类 action）；默认关闭。
    #[serde(default)]
    system_input_enabled: bool,
    /// 是否开启窗口实时预览（cua-preview 悬浮窗订阅，ADR-015 D9）；默认开启。
    #[serde(default = "default_preview_enabled")]
    preview_enabled: bool,
}

/// `preview_enabled` 的 serde 缺省（旧文件缺字段自然升级为 true）。
fn default_preview_enabled() -> bool {
    true
}

impl Default for ComputerUseConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            system_input_enabled: false,
            preview_enabled: true,
        }
    }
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
            Arc::new(Mutex::new(load_config(&path)))
        }))
    }

    /// 指定分区当前是否启用 Computer Use。
    pub fn enabled_in(&self, partition: &UserPartition) -> bool {
        self.state_in(partition)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .enabled
    }

    /// 指定分区当前是否允许系统级键鼠注入（`computer` 键鼠类 action）。
    pub fn system_input_enabled_in(&self, partition: &UserPartition) -> bool {
        self.state_in(partition)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .system_input_enabled
    }

    /// 指定分区当前是否开启窗口实时预览（ADR-015 D9，默认 true）。
    pub fn preview_enabled_in(&self, partition: &UserPartition) -> bool {
        self.state_in(partition)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .preview_enabled
    }

    /// 过渡包装（P6 删）：按座位分区，内部走 [`Self::enabled_in`]。
    pub fn enabled(&self) -> bool {
        self.enabled_in(&self.seat.partition_or_public(&self.data_dir))
    }

    /// 过渡包装（P6 删）：按座位分区，内部走 [`Self::system_input_enabled_in`]。
    pub fn system_input_enabled(&self) -> bool {
        self.system_input_enabled_in(&self.seat.partition_or_public(&self.data_dir))
    }

    /// 设置指定分区的启用状态并落盘（落分区自身文件，自动建父目录）。
    ///
    /// 只改 `enabled` 字段，保留同分区已有的 `system_input_enabled`。
    pub fn set_enabled_in(&self, partition: &UserPartition, enabled: bool) -> Result<bool, String> {
        self.update_in(partition, |config| config.enabled = enabled)?;
        Ok(enabled)
    }

    /// 设置指定分区的系统输入开关并落盘（保留 `enabled`）。
    pub fn set_system_input_enabled_in(
        &self,
        partition: &UserPartition,
        system_input_enabled: bool,
    ) -> Result<bool, String> {
        self.update_in(partition, |config| {
            config.system_input_enabled = system_input_enabled;
        })?;
        Ok(system_input_enabled)
    }

    /// 在分区当前配置上原地修改后落盘，并同步缓存。
    fn update_in(
        &self,
        partition: &UserPartition,
        apply: impl FnOnce(&mut ComputerUseConfig),
    ) -> Result<(), String> {
        let state = self.state_in(partition);
        let mut config = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        apply(&mut config);
        let json = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?;
        write_partition_file(&partition.computer_use_settings_file(), &json)?;
        *state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = config;
        Ok(())
    }

    /// 过渡包装（P6 删）：按座位分区（未登录回退公共根），内部走 [`Self::set_enabled_in`]。
    pub fn set_enabled(&self, enabled: bool) -> Result<bool, String> {
        self.set_enabled_in(&self.seat.partition_or_public(&self.data_dir), enabled)
    }

    /// 过渡包装（P6 删）：按座位分区，内部走 [`Self::preview_enabled_in`]。
    pub fn preview_enabled(&self) -> bool {
        self.preview_enabled_in(&self.seat.partition_or_public(&self.data_dir))
    }

    /// 设置指定分区的窗口实时预览开关并落盘（保留其余开关）。
    pub fn set_preview_enabled_in(
        &self,
        partition: &UserPartition,
        preview_enabled: bool,
    ) -> Result<bool, String> {
        self.update_in(partition, |config| {
            config.preview_enabled = preview_enabled;
        })?;
        Ok(preview_enabled)
    }
}

/// 读取落盘配置（文件不存在或解析失败时取默认值：两开关均 false）。
fn load_config(path: &std::path::Path) -> ComputerUseConfig {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<ComputerUseConfig>(&s).ok())
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "computer_use_tests.rs"]
mod tests;
