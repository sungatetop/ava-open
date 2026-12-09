//! `welcome.json` 的读写绑定存储：加载、原子写、默认值与陈旧判定。
//!
//! 写入路径只对 [`super::tools::WelcomeGenerateTool`] 开放（`save_atomic`），
//! 保证「校验即写入前置条件」这一不变量的唯一入口。

use std::collections::HashSet;
use std::path::PathBuf;

use crate::sessions::SessionInfo;

use super::{WelcomeCard, WelcomeData};

/// 欢迎数据陈旧的时间兜底窗口（fingerprint 为主，超时强制刷新为辅）。
const STALE_AFTER_HOURS: i64 = 24;
/// 防重复的近期 greeting 容量。
pub(super) const RECENT_GREETINGS_CAP: usize = 5;

/// 欢迎页缓存的唯一读写入口。
///
/// 无自有状态：分区一律由调用方显式传入（登录态落用户分区，未登录落公共根）。
#[derive(Debug, Clone, Copy, Default)]
pub struct WelcomeStore;

impl WelcomeStore {
    pub fn new() -> Self {
        Self
    }

    /// `welcome.json` 落盘路径（用户分区感知：登录态落
    /// `users/<uid>/welcome.json`，未登录落公共根——分区由调用方显式传入，
    /// 不再内部解析进程级登录态）。
    ///
    /// 刻意不做旧机器级文件迁移：缓存是按用户生成的个性化内容，机器级旧文件
    /// 可能属于其他账号——迁移动作本身就是跨用户泄漏，登录态一律从 defaults
    /// 起步并按需重新生成。
    pub fn path(&self, partition: &ava_harness::transcript::UserPartition) -> PathBuf {
        partition.root().join("welcome.json")
    }

    /// 读取缓存的欢迎数据（文件缺失/损坏返回 None）。
    pub fn load(&self, partition: &ava_harness::transcript::UserPartition) -> Option<WelcomeData> {
        let text = std::fs::read_to_string(self.path(partition)).ok()?;
        match serde_json::from_str::<WelcomeData>(&text) {
            Ok(d) => Some(d),
            Err(e) => {
                tracing::warn!("welcome.json 解析失败，忽略缓存: {e}");
                None
            }
        }
    }

    /// 原子写缓存（tmp + rename）。
    pub fn save_atomic(
        &self,
        data: &WelcomeData,
        partition: &ava_harness::transcript::UserPartition,
    ) -> std::io::Result<()> {
        let path = self.path(partition);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        let json = serde_json::to_string_pretty(data).map_err(std::io::Error::other)?;
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, &path)
    }

    /// 会话指纹：`{最新 updated_at}:{会话数}`。
    pub fn fingerprint(sessions: &[SessionInfo]) -> String {
        format!(
            "{}:{}",
            sessions
                .first()
                .map(|s| s.updated_at.as_str())
                .unwrap_or_default(),
            sessions.len()
        )
    }

    /// 陈旧判定：fingerprint 不一致，或生成时间超过 `STALE_AFTER_HOURS`。
    pub fn is_stale(data: &WelcomeData, fingerprint: &str) -> bool {
        if data.fingerprint != fingerprint {
            return true;
        }
        match chrono::DateTime::parse_from_rfc3339(&data.generated_at) {
            Ok(t) => chrono::Utc::now().signed_duration_since(t).num_hours() >= STALE_AFTER_HOURS,
            Err(_) => true,
        }
    }

    /// 近期 greeting 防重复链：上一版 greeting 头插、去空去重、截断
    /// [`RECENT_GREETINGS_CAP`] 条。
    pub fn recent_greetings(prev: Option<&WelcomeData>) -> Vec<String> {
        let mut recent = Vec::new();
        let mut seen = HashSet::new();
        if let Some(prev) = prev {
            for greeting in std::iter::once(&prev.greeting).chain(prev.recent_greetings.iter()) {
                let greeting = greeting.trim();
                if !greeting.is_empty() && seen.insert(greeting.to_string()) {
                    recent.push(greeting.to_string());
                }
            }
        }
        recent.truncate(RECENT_GREETINGS_CAP);
        recent
    }
}

/// 默认欢迎数据（与前端静态降级同文案；fingerprint 为空即视为陈旧，触发生成）。
///
/// 默认卡片无工作空间归属（`workspace_path: None`）：点击沿用当前工作空间。
pub fn defaults() -> WelcomeData {
    WelcomeData {
        greeting: "您好，我是 Ava。我可以帮您完成各种任务，从规划到执行。".to_string(),
        actions: vec![
            WelcomeCard {
                title: "规划项目".to_string(),
                prompt: "帮我规划一个项目".to_string(),
                workspace_path: None,
            },
            WelcomeCard {
                title: "解释代码".to_string(),
                prompt: "解释这段代码".to_string(),
                workspace_path: None,
            },
            WelcomeCard {
                title: "总结进展".to_string(),
                prompt: "总结当前工作进展".to_string(),
                workspace_path: None,
            },
            WelcomeCard {
                title: "创作画布".to_string(),
                prompt: "生成一个创作画布".to_string(),
                workspace_path: None,
            },
        ],
        generated_at: String::new(),
        fingerprint: String::new(),
        recent_greetings: Vec::new(),
    }
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
