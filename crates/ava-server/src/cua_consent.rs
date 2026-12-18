//! CUA 每应用授权（per-app consent）存储（P3a：按用户分区键控）。
//!
//! 持久化到用户分区的 `cua-consents.json`（`<data_dir>/users/<uid>/`；匿名/公共
//! 分区即数据根目录），以**规范化 exe 路径**为身份键（见
//! [`ava_computer::normalize_app_key`]），记录 `allow` / `deny` 两类决策。
//! `always` 作用域落盘；`session` 作用域仅存内存（随进程退出失效）。
//! 决策见 `docs/ava-computer/decisions/adr-003-per-app-consent.md`。
//!
//! 本模块只负责存储与查询；工具侧的短路判定由 `ava-computer` 依据注入的
//! [`AppConsentGate`] 完成，审批免批接入见 P3b。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

use ava_computer::{AppConsent, UNKNOWN_APP_KEY};
use ava_harness::transcript::UserPartition;
use serde::{Deserialize, Serialize};

use crate::app_settings::{partition_read_path, write_partition_file};
use crate::seat::SeatSlot;

/// 授权作用域。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsentScope {
    /// 仅当前进程有效（不落盘）。
    Session,
    /// 跨会话有效（落盘）。
    Always,
}

/// 授权决策。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsentDecision {
    Allow,
    Deny,
}

/// 一条授权记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsentEntry {
    pub decision: ConsentDecision,
    pub scope: ConsentScope,
    /// `app_id`（exe 文件名派生，仅展示/审计用，不作身份键）。
    #[serde(default)]
    pub app_id: String,
    /// 原始 exe 路径（展示/审计用）。
    #[serde(default)]
    pub exe_path: String,
    /// 更新时间（RFC 3339；`session` 记录为空）。
    #[serde(default)]
    pub updated_at: String,
}

/// 落盘结构（`session` 作用域不写入）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ConsentFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    apps: HashMap<String, ConsentEntry>,
}

fn default_version() -> u32 {
    1
}

/// 分区授权表缓存：uid → `{ app_key → entry }`（`None` = 匿名公共根）。
type ConsentCache = Arc<RwLock<HashMap<Option<Arc<str>>, Arc<Mutex<HashMap<String, ConsentEntry>>>>>>;

/// 每应用授权存储。
///
/// 构造期不读盘；分区授权表在首次访问时惰性加载（只载入 `always` 记录）。
#[derive(Clone)]
pub struct CuaConsentStore {
    data_dir: PathBuf,
    seat: Arc<SeatSlot>,
    cache: ConsentCache,
}

impl CuaConsentStore {
    /// 构造存储（不读盘）。
    pub fn new(data_dir: &std::path::Path, seat: Arc<SeatSlot>) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            seat,
            cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// 取分区授权表（惰性加载落盘的 `always` 记录）。
    fn table_in(&self, partition: &UserPartition) -> Arc<Mutex<HashMap<String, ConsentEntry>>> {
        let key: Option<Arc<str>> = partition.uid().map(Arc::from);
        let cached = self
            .cache
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key)
            .map(Arc::clone);
        if let Some(table) = cached {
            return table;
        }
        // 读锁须在取写锁前释放，否则同一线程读后写会死锁。
        let mut cache = self
            .cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = partition_read_path(&self.data_dir, partition, UserPartition::cua_consents_file);
        Arc::clone(cache.entry(key).or_insert_with(|| {
            Arc::new(Mutex::new(load_consents(&path)))
        }))
    }

    /// 查询规范化 `app_key` 的授权判定（`unknown` 恒为 `Unset`，见 ADR-003 D3）。
    pub fn decision_in(&self, partition: &UserPartition, app_key: &str) -> AppConsent {
        if app_key == UNKNOWN_APP_KEY {
            return AppConsent::Unset;
        }
        let table = self.table_in(partition);
        let guard = table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match guard.get(app_key).map(|entry| entry.decision) {
            Some(ConsentDecision::Allow) => AppConsent::Allow,
            Some(ConsentDecision::Deny) => AppConsent::Deny,
            None => AppConsent::Unset,
        }
    }

    /// 过渡包装（P6 删）：按座位分区，内部走 [`Self::decision_in`]。
    pub fn decision(&self, app_key: &str) -> AppConsent {
        self.decision_in(&self.seat.partition_or_public(&self.data_dir), app_key)
    }

    /// 生成注入给 `ava-computer` 的授权查询闭包（绑定分区）。
    pub fn gate_for(&self, partition: &UserPartition) -> ava_computer::AppConsentGate {
        let store = self.clone();
        let partition = partition.clone();
        Arc::new(move |app_key: &str| store.decision_in(&partition, app_key))
    }

    /// 过渡包装（P6 删）：按座位分区**每次调用实时解析**，内部走
    /// [`Self::decision_in`]。工具面是进程级单例，座位切换（登录/切号）后须
    /// 立即改读新分区，故不能在建闭包时固化分区。
    pub fn gate(&self) -> ava_computer::AppConsentGate {
        let store = self.clone();
        Arc::new(move |app_key: &str| store.decision(app_key))
    }

    /// 写入一条授权记录；`always` 落盘，`session` 仅内存（ADR-003 D1/D4）。
    pub fn set_in(
        &self,
        partition: &UserPartition,
        app_key: &str,
        decision: ConsentDecision,
        scope: ConsentScope,
        app_id: &str,
        exe_path: &str,
    ) -> Result<(), String> {
        if app_key == UNKNOWN_APP_KEY || app_key.trim().is_empty() {
            return Err("unknown app cannot be remembered; approve it per call".into());
        }
        let entry = ConsentEntry {
            decision,
            scope,
            app_id: app_id.to_string(),
            exe_path: exe_path.to_string(),
            updated_at: if scope == ConsentScope::Always {
                now_rfc3339()
            } else {
                String::new()
            },
        };
        let table = self.table_in(partition);
        table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(app_key.to_string(), entry);
        if scope == ConsentScope::Always {
            self.persist_in(partition)?;
        }
        Ok(())
    }

    /// 撤销单条授权（落盘记录同步删除）。
    pub fn remove_in(&self, partition: &UserPartition, app_key: &str) -> Result<(), String> {
        let table = self.table_in(partition);
        let removed = table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(app_key);
        if removed.is_some_and(|entry| entry.scope == ConsentScope::Always) {
            self.persist_in(partition)?;
        }
        Ok(())
    }

    /// 清空该分区的全部授权（含内存 `session` 记录）。
    pub fn clear_in(&self, partition: &UserPartition) -> Result<(), String> {
        self.table_in(partition)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        self.persist_in(partition)
    }

    /// 列出该分区全部授权记录（按 `app_key` 排序，供设置页展示）。
    pub fn list_in(&self, partition: &UserPartition) -> Vec<(String, ConsentEntry)> {
        let table = self.table_in(partition);
        let mut items: Vec<(String, ConsentEntry)> = table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(key, entry)| (key.clone(), entry.clone()))
            .collect();
        items.sort_by(|a, b| a.0.cmp(&b.0));
        items
    }

    /// 把 `always` 记录写回分区文件（`session` 记录不落盘）。
    fn persist_in(&self, partition: &UserPartition) -> Result<(), String> {
        let table = self.table_in(partition);
        let apps: HashMap<String, ConsentEntry> = table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(_, entry)| entry.scope == ConsentScope::Always)
            .map(|(key, entry)| (key.clone(), entry.clone()))
            .collect();
        let file = ConsentFile {
            version: default_version(),
            apps,
        };
        let json = serde_json::to_string_pretty(&file).map_err(|e| e.to_string())?;
        write_partition_file(&partition.cua_consents_file(), &json)
    }
}

/// 读取落盘授权（文件不存在或解析失败时视为空表）。
fn load_consents(path: &std::path::Path) -> HashMap<String, ConsentEntry> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<ConsentFile>(&s).ok())
        .map(|file| file.apps)
        .unwrap_or_default()
}

/// 当前时间（RFC 3339，秒级）。
fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339()
}

#[cfg(test)]
#[path = "cua_consent_tests.rs"]
mod tests;
