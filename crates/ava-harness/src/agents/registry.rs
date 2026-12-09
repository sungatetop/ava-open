//! 智能体注册中心 — 管理「活着的」智能体实例。
//!
//! 区别于 `TaskRegistry`（管理任务），`AgentRegistry` 管理**智能体实例**：身份、状态、
//! 派生关系、取消信号。支持确定性身份 `agentName@teamName`。

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

/// 智能体状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Idle,
    Running,
    Done,
    Failed,
    Cancelled,
}

/// 智能体实例。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentInstance {
    pub agent_id: String,
    pub agent_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub status: AgentStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// 智能体句柄 — 提供取消信号。
#[derive(Clone)]
pub struct AgentHandle {
    pub agent_id: String,
    cancel_tx: watch::Sender<bool>,
}

impl AgentHandle {
    /// 请求取消。
    pub fn cancel(&self) {
        let _ = self.cancel_tx.send(true);
    }

    /// 取消信号（watch receiver，值为 true 表示已取消）。
    pub fn cancelled(&self) -> watch::Receiver<bool> {
        self.cancel_tx.subscribe()
    }
}

/// 确定性身份辅助。
pub fn format_agent_id(agent_name: &str, team_name: &str) -> String {
    format!("{agent_name}@{team_name}")
}

/// 解析 `agentName@teamName`。无 `@` 时返回 None。
pub fn parse_agent_id(agent_id: &str) -> Option<(&str, &str)> {
    let at = agent_id.find('@')?;
    Some((&agent_id[..at], &agent_id[at + 1..]))
}

/// 清洗智能体名（禁止 `@`）。
pub fn sanitize_agent_name(name: &str) -> String {
    name.replace('@', "_")
}

/// 智能体注册中心。
#[derive(Clone)]
pub struct AgentRegistry {
    agents: Arc<Mutex<HashMap<String, AgentInstance>>>,
    handles: Arc<Mutex<HashMap<String, AgentHandle>>>,
    seq: Arc<Mutex<u64>>,
    /// 当前已占用 spawn 槽位数（RAII 配额计数）。
    active_spawns: Arc<AtomicU32>,
    /// 每会话最大并发子 agent 数（`None` 表示不限制）。
    max_concurrent_agents: Option<u32>,
    /// 最大 spawn 深度（`None` 表示不限制）。
    max_spawn_depth: Option<u32>,
    /// 状态变更总线：任意实例状态变化时 `send`，供事件驱动等待。
    status_tx: Arc<watch::Sender<()>>,
    /// 根 agent id（主智能体）。用于保护性校验（不可取消 root / 自身）。
    root_agent_id: Arc<Mutex<Option<String>>>,
}

/// 子 Agent 配额超限错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentLimitError {
    /// 并发子 agent 数已达上限。
    ConcurrentLimit { max: u32 },
    /// spawn 深度超限。
    DepthLimit { max: u32 },
}

impl std::fmt::Display for AgentLimitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AgentLimitError::ConcurrentLimit { max } => {
                write!(f, "subagent concurrency limit reached (max {max})")
            }
            AgentLimitError::DepthLimit { max } => {
                write!(f, "subagent spawn depth limit reached (max {max})")
            }
        }
    }
}

impl std::error::Error for AgentLimitError {}

/// RAII 配额占位：`Drop` 时自动释放对应 spawn 槽位。
///
/// 持有期间该子 agent 占用一个并发槽位，
/// 运行结束（无论成功/失败）经 `Drop` 释放，避免泄漏。
#[derive(Debug)]
pub struct SpawnReservation<'a> {
    registry: &'a AgentRegistry,
}

impl Drop for SpawnReservation<'_> {
    fn drop(&mut self) {
        self.registry.active_spawns.fetch_sub(1, Ordering::SeqCst);
    }
}

impl fmt::Debug for AgentRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentRegistry")
            .field("active_spawns", &self.active_spawns.load(Ordering::SeqCst))
            .field("max_concurrent_agents", &self.max_concurrent_agents)
            .field("max_spawn_depth", &self.max_spawn_depth)
            .finish()
    }
}

impl Default for AgentRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentRegistry {
    pub fn new() -> Self {
        let (status_tx, _) = watch::channel(());
        Self {
            agents: Arc::new(Mutex::new(HashMap::new())),
            handles: Arc::new(Mutex::new(HashMap::new())),
            seq: Arc::new(Mutex::new(0)),
            active_spawns: Arc::new(AtomicU32::new(0)),
            max_concurrent_agents: None,
            max_spawn_depth: None,
            status_tx: Arc::new(status_tx),
            root_agent_id: Arc::new(Mutex::new(None)),
        }
    }

    /// 设置并发配额与深度限制。
    pub fn with_limits(
        mut self,
        max_concurrent_agents: Option<u32>,
        max_spawn_depth: Option<u32>,
    ) -> Self {
        self.max_concurrent_agents = max_concurrent_agents;
        self.max_spawn_depth = max_spawn_depth;
        self
    }

    /// 声明根 agent（主智能体）。用于保护性校验（不可取消 root）。
    pub fn set_root_agent(&self, agent_id: &str) {
        *self.root_agent_id.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(agent_id.to_string());
    }

    /// 根 agent id。
    pub fn root_agent_id(&self) -> Option<String> {
        self.root_agent_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// 预留一个 spawn 槽位（RAII）。
    ///
    /// 超过并发上限时返回 `AgentLimitError::ConcurrentLimit`。成功返回的
    /// `SpawnReservation` 在 `Drop` 时自动释放槽位。
    pub fn reserve_spawn_slot(&self) -> Result<SpawnReservation<'_>, AgentLimitError> {
        if let Some(max) = self.max_concurrent_agents {
            let current = self.active_spawns.load(Ordering::SeqCst);
            if current >= max {
                return Err(AgentLimitError::ConcurrentLimit { max });
            }
        }
        self.active_spawns.fetch_add(1, Ordering::SeqCst);
        Ok(SpawnReservation { registry: self })
    }

    /// 是否超过 spawn 深度限制。
    pub fn exceeds_spawn_depth_limit(&self, depth: u32) -> bool {
        self.max_spawn_depth
            .map(|max| depth > max)
            .unwrap_or(false)
    }

    /// 当前已占用的 spawn 槽位数。
    pub fn active_spawn_count(&self) -> u32 {
        self.active_spawns.load(Ordering::SeqCst)
    }

    /// 注册一个智能体实例。`agent_id` 由调用方决定（确定性或一次性）。
    pub fn register(
        &self,
        agent_id: &str,
        agent_type: &str,
        team_name: Option<String>,
        parent_id: Option<String>,
    ) -> AgentHandle {
        let (tx, _) = watch::channel(false);
        let instance = AgentInstance {
            agent_id: agent_id.to_string(),
            agent_type: agent_type.to_string(),
            team_name,
            parent_id,
            status: AgentStatus::Idle,
            session_id: None,
            error: None,
        };
        self.agents.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(agent_id.to_string(), instance);
        let handle = AgentHandle { agent_id: agent_id.to_string(), cancel_tx: tx };
        self.handles.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(agent_id.to_string(), handle.clone());
        handle
    }

    /// 注册一个一次性子智能体（自动生成 agent_id），返回 (id, handle)。
    pub fn register_child(&self, agent_type: &str, parent_id: Option<&str>) -> (String, AgentHandle) {
        let mut seq = self.seq.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *seq += 1;
        let id = format!("agent_{seq}");
        let handle = self.register(&id, agent_type, None, parent_id.map(std::string::ToString::to_string));
        (id, handle)
    }

    /// 标记状态。状态变化时触发 watch 总线（供事件驱动等待）。
    pub fn set_status(&self, agent_id: &str, status: AgentStatus, error: Option<String>) {
        if let Some(info) = self.agents.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_mut(agent_id) {
            info.status = status;
            info.error = error;
            let _ = self.status_tx.send(());
        }
    }

    /// 状态变更总线接收器：`changed().await` 在任意实例状态变化时返回。
    pub fn status_changed(&self) -> watch::Receiver<()> {
        self.status_tx.subscribe()
    }

    /// 绑定会话。
    pub fn bind_session(&self, agent_id: &str, session_id: &str) {
        if let Some(info) = self.agents.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_mut(agent_id) {
            info.session_id = Some(session_id.to_string());
        }
    }

    /// 查询单个实例。
    pub fn get(&self, agent_id: &str) -> Option<AgentInstance> {
        self.agents.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(agent_id).cloned()
    }

    /// 列出全部实例。
    pub fn list(&self) -> Vec<AgentInstance> {
        self.agents.lock().unwrap_or_else(std::sync::PoisonError::into_inner).values().cloned().collect()
    }

    /// 取消单个（状态 + 信号）。返回取消前状态；目标不存在返回 `None`。
    pub fn cancel(&self, agent_id: &str) -> Option<AgentStatus> {
        let previous = self.get(agent_id).map(|a| a.status)?;
        if let Some(handle) = self.handles.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(agent_id) {
            handle.cancel();
        }
        self.set_status(agent_id, AgentStatus::Cancelled, None);
        Some(previous)
    }

    /// 受保护的取消：拒绝取消 root 与自身（`self_id`）。
    ///
    /// 返回 `Ok(Some(previous_status))` 表示已取消；`Ok(None)` 表示目标已不存在（视为已结束）；
    /// `Err` 表示触发保护性校验（root / 自身）。
    pub fn cancel_with_guard(
        &self,
        agent_id: &str,
        self_id: &str,
    ) -> Result<Option<AgentStatus>, String> {
        if Some(agent_id) == self.root_agent_id().as_deref() {
            return Err(format!("cannot cancel root agent `{agent_id}`"));
        }
        if agent_id == self_id {
            return Err(
                "cannot cancel yourself; return your result and let the parent cancel you"
                    .to_string(),
            );
        }
        Ok(self.cancel(agent_id))
    }

    /// 取消所有运行中实例（会话结束统一清理）。
    pub fn cancel_all(&self) {
        let ids: Vec<String> = {
            let agents = self.agents.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            agents
                .values()
                .filter(|a| a.status == AgentStatus::Running || a.status == AgentStatus::Idle)
                .map(|a| a.agent_id.clone())
                .collect()
        };
        for id in ids {
            self.cancel(&id);
        }
    }

    /// 是否队友（带 team_name）。
    pub fn is_teammate(&self, agent_id: &str) -> bool {
        self.get(agent_id).and_then(|a| a.team_name).is_some()
    }

    /// 是否团队 leader。`lead_agent_id` 为团队上下文中声明的 leader。
    pub fn is_team_lead(&self, agent_id: &str, lead_agent_id: &str) -> bool {
        agent_id == lead_agent_id
    }

    /// 列出某团队的全部队友。
    pub fn teammates_of(&self, team_name: &str) -> Vec<AgentInstance> {
        self.agents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter(|a| a.team_name.as_deref() == Some(team_name))
            .cloned()
            .collect()
    }

    /// 是否还有运行中/空闲的队友（用于等待空闲）。
    pub fn has_active_teammates(&self, team_name: &str) -> bool {
        self.teammates_of(team_name)
            .iter()
            .any(|a| a.status == AgentStatus::Running || a.status == AgentStatus::Idle)
    }

    /// 枚举某父智能体的直接子智能体（按 `parent_id` 关联）。
    ///
    /// 返回按 `agent_id` 排序的直接后代实例；无子节点返回空 vec。
    pub fn children_of(&self, parent_id: &str) -> Vec<AgentInstance> {
        let mut children: Vec<AgentInstance> = self
            .agents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter(|a| a.parent_id.as_deref() == Some(parent_id))
            .cloned()
            .collect();
        children.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
        children
    }

    /// 枚举某父智能体的全部后代（含间接，深度优先）。
    pub fn descendants_of(&self, parent_id: &str) -> Vec<AgentInstance> {
        let mut out = Vec::new();
        let mut stack = vec![parent_id.to_string()];
        let mut seen = std::collections::HashSet::new();
        while let Some(id) = stack.pop() {
            if !seen.insert(id.clone()) {
                continue;
            }
            let children = self.children_of(&id);
            for child in children {
                out.push(child.clone());
                stack.push(child.agent_id);
            }
        }
        out
    }
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;