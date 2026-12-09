//! 欢迎页个性化卡片（WelcomeAgent 驱动）。
//!
//! 基于「最近会话历史 + 记忆」生成个性化 greeting 与 4 个快捷操作卡片，
//! 结果持久化到当前用户分区的 `welcome.json`（登录态 `users/<uid>/`，未登录
//! 回退机器级根；只存最新一份 + 最近 5 条 greeting 防重复）。
//! 生成由端点惰性触发（fingerprint 陈旧判定 + 按分区键控的 CAS 防并发），
//! 失败静默保留旧缓存/默认值，不阻塞欢迎页返回。
//!
//! 生成过程由 [`WelcomeAgent`] 经 `run_agent_loop` 驱动：模型只通过
//! `welcome_query` 读上下文、只通过 `welcome_generate` 写缓存，校验即写入
//! 前置条件（不再解析自由文本）；存储读写集中在 [`WelcomeStore`]。

mod agent;
mod store;
mod tools;

pub use agent::WelcomeAgent;
pub use store::{defaults, WelcomeStore};
pub use tools::{WelcomeGenerateTool, WelcomeQueryTool};

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::providers::router::ProviderRouter;
use crate::sessions::SessionInfo;

/// 快捷操作卡片。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WelcomeCard {
    pub title: String,
    pub prompt: String,
    /// 卡片归属的工作空间路径（生成时按来源会话归属，经白名单校验）。
    ///
    /// `None` = 无归属（通用引导卡片）：点击时沿用当前工作空间。
    /// `#[serde(default)]` 兼容旧版 `welcome.json`（无该字段）。
    #[serde(default)]
    pub workspace_path: Option<String>,
}

/// 欢迎页数据（`welcome.json` 持久化结构）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WelcomeData {
    pub greeting: String,
    /// 校验后恰 4 个。
    pub actions: Vec<WelcomeCard>,
    /// 生成时间（RFC3339）。
    pub generated_at: String,
    /// 生成时会话指纹（`{latest_updated_at}:{count}`）。
    pub fingerprint: String,
    /// 近期已生成过的 greeting（注入 prompt 防重复）。
    pub recent_greetings: Vec<String>,
}

/// 最近会话摘要（`welcome_query` 的结构化输出；卡片归属白名单由此派生）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WelcomeSessionBrief {
    pub title: String,
    pub updated_at: String,
    /// 会话所属工作空间路径（空字符串 = 未记录）。
    pub workspace_path: String,
}

/// handler 层组装的生成上下文（纯数据，service 不依赖 sessions/memory，单测友好）。
#[derive(Debug, Clone)]
pub struct WelcomeContext {
    pub sessions_brief: String,
    pub memory_brief: String,
    /// 组装时会话指纹（生成完成时落库，漂移由下次 GET 的 stale 判定兜底）。
    pub fingerprint: String,
    /// 允许卡片归属的工作空间路径白名单（模型输出越界即置空）。
    pub allowed_workspaces: Vec<String>,
    /// 最近会话摘要（`welcome_query` 结构化输出 + 跨工作空间补足）。
    pub recent_sessions: Vec<WelcomeSessionBrief>,
}

/// 欢迎页卡片生成服务。
pub struct WelcomeService {
    store: WelcomeStore,
    router: Arc<Mutex<ProviderRouter>>,
    default_model: String,
    /// 生成中标记（CAS 防并发重复生成；按分区路径键控，跨用户不互斥）。
    generating: Arc<Mutex<HashMap<PathBuf, Arc<AtomicBool>>>>,
}

impl WelcomeService {
    pub fn new(router: Arc<Mutex<ProviderRouter>>, default_model: String) -> Self {
        Self {
            store: WelcomeStore::new(),
            router,
            default_model,
            generating: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 目标分区路径对应的生成中标记（按需建槽；不同用户各持一份，互不阻塞）。
    fn generating_flag(
        &self,
        partition: &ava_harness::transcript::UserPartition,
    ) -> Arc<AtomicBool> {
        self.generating
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(self.store.path(partition))
            .or_default()
            .clone()
    }

    /// 读取缓存的欢迎数据（文件缺失/损坏返回 None）。
    pub fn load(&self, partition: &ava_harness::transcript::UserPartition) -> Option<WelcomeData> {
        self.store.load(partition)
    }

    /// 会话指纹：`{最新 updated_at}:{会话数}`。
    pub fn fingerprint(sessions: &[SessionInfo]) -> String {
        WelcomeStore::fingerprint(sessions)
    }

    /// 陈旧判定：fingerprint 不一致，或生成时间超过 `STALE_AFTER_HOURS`。
    pub fn is_stale(data: &WelcomeData, fingerprint: &str) -> bool {
        WelcomeStore::is_stale(data, fingerprint)
    }

    /// 尝试后台生成：CAS 成功才 spawn（同一用户分区同一时刻至多一个生成任务）。
    ///
    /// `partition` 由请求侧捕获后显式传入：后台任务不读全局座位槽位，避免
    /// 生成期间用户切号导致产物写入他人分区（跨账号污染）。
    /// 默认模型 Provider 未配置时直接返回 false（不生成，端点恒返回 defaults）。
    pub fn try_spawn_generate(
        self: &Arc<Self>,
        partition: &ava_harness::transcript::UserPartition,
        ctx: WelcomeContext,
    ) -> bool {
        let available = self
            .router
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .resolve_arc(&self.default_model)
            .is_some();
        if !available {
            return false;
        }
        let flag = self.generating_flag(partition);
        if flag
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        let svc = Arc::clone(self);
        let partition = partition.clone();
        tokio::spawn(async move {
            let result = svc.generate(&partition, ctx).await;
            // 无论成败统一复位，避免 panic/Err 卡死后续生成。
            flag.store(false, Ordering::Release);
            match result {
                Ok(d) => tracing::info!(
                    greeting_chars = d.greeting.chars().count(),
                    actions = d.actions.len(),
                    "welcome 卡片已生成"
                ),
                Err(e) => tracing::warn!("welcome 卡片生成失败: {e}"),
            }
        });
        true
    }

    /// 执行一次生成：委托 [`WelcomeAgent`]（校验与落盘都在工具内）。
    async fn generate(
        &self,
        partition: &ava_harness::transcript::UserPartition,
        ctx: WelcomeContext,
    ) -> Result<WelcomeData, String> {
        WelcomeAgent::new(
            self.store.clone(),
            Arc::clone(&self.router),
            self.default_model.clone(),
            partition.clone(),
        )
        .run(ctx)
        .await
    }
}

/// 按字符数截断（超长补省略号）。
pub fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut cut: String = s.chars().take(max).collect();
    cut.push('…');
    cut
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
