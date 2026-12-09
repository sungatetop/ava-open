//! 会话权限状态 [`SessionModeState`]：两轴单一事实源。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use super::types::{ApprovalTier, WorkflowState};
use crate::sessions::rules::{PermissionRuleStore, SessionRuleSet};

/// 会话权限状态（单会话一个实例，多线程共享）。
///
/// 两轴各自独立切换：审批档位 [`ApprovalTier`] + 工作流状态 [`WorkflowState`]；
/// 另携带自定义规则集（按工作空间加载，供规则预检与 `custom` 档决策），
/// 并持有会话 ID 用于派生计划文件路径（G3 计划文件机制）。
#[derive(Debug)]
pub struct SessionModeState {
    tier: Mutex<ApprovalTier>,
    workflow: Mutex<WorkflowState>,
    /// 自定义规则集（与决策层共享）。
    rules: Arc<Mutex<SessionRuleSet>>,
    /// 规则存储（按工作空间落盘）。
    rule_store: PermissionRuleStore,
    /// 会话 ID（计划文件 slug 派生源；无会话装配/测试为空 → 无计划文件）。
    session_id: String,
}

impl Default for SessionModeState {
    fn default() -> Self {
        Self {
            tier: Mutex::new(ApprovalTier::default()),
            workflow: Mutex::new(WorkflowState::default()),
            rules: Arc::new(Mutex::new(SessionRuleSet::default())),
            rule_store: PermissionRuleStore::default(),
            session_id: String::new(),
        }
    }
}

impl SessionModeState {
    /// 以指定审批档位新建（工作流缺省 [`WorkflowState::Normal`]）。
    pub fn new(tier: ApprovalTier) -> Self {
        Self {
            tier: Mutex::new(tier),
            ..Default::default()
        }
    }

    /// 以指定审批档位 + 会话 ID + 工作空间规则存储新建（会话装配用）。
    pub fn new_with_store(
        tier: ApprovalTier,
        session_id: impl Into<String>,
        store: PermissionRuleStore,
    ) -> Self {
        let rules = Arc::new(Mutex::new(store.load()));
        Self {
            tier: Mutex::new(tier),
            rules,
            rule_store: store,
            session_id: session_id.into(),
            ..Default::default()
        }
    }

    /// 当前审批档位。
    pub fn tier(&self) -> ApprovalTier {
        *self
            .tier
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 切换审批档位。
    pub fn set_tier(&self, tier: ApprovalTier) {
        *self
            .tier
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = tier;
    }

    /// 当前工作流状态。
    pub fn workflow(&self) -> WorkflowState {
        *self
            .workflow
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 切换工作流状态。
    pub fn set_workflow(&self, workflow: WorkflowState) {
        *self
            .workflow
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = workflow;
    }

    /// 是否处于 plan 模式（工作流状态轴）。
    pub fn is_plan(&self) -> bool {
        self.workflow() == WorkflowState::Plan
    }

    /// 当前会话计划文件的工作区相对路径（无会话 ID 时 `None`）。
    ///
    /// 确定性派生自 session_id 前 8 位：resume 时 session_id 不变 →
    /// 文件天然续接（对齐 claude-code `getPlanFilePath`，免恢复逻辑）。
    pub fn plan_file_rel(&self) -> Option<String> {
        (!self.session_id.is_empty()).then(|| {
            let slug = self
                .session_id
                .get(..8)
                .unwrap_or(&self.session_id)
                .to_lowercase();
            format!(".ava/plans/plan-{slug}.md")
        })
    }

    /// 计划文件绝对路径（需同时有会话 ID 与工作空间根）。
    pub fn plan_file_abs(&self) -> Option<PathBuf> {
        let rel = self.plan_file_rel()?;
        self.rule_store
            .workspace_root()
            .map(|w| w.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)))
    }

    /// 当前自定义规则集（克隆读取，避免长持锁）。
    pub fn rules(&self) -> SessionRuleSet {
        self.rules
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// 更新自定义规则集并落盘到工作空间数据目录。
    pub fn set_rules(&self, rules: SessionRuleSet) {
        let _ = self
            .rule_store
            .save(&rules)
            .map_err(|e| tracing::warn!("persist permission rules failed: {e}"));
        *self
            .rules
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = rules;
    }
}
