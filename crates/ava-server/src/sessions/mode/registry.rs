//! 会话权限状态注册表 [`SessionModeRegistry`]（`session_id → 状态`）。

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use super::state::SessionModeState;
use super::types::{ApprovalTier, WorkflowState};
use crate::sessions::rules::{PermissionRuleStore, SessionRuleSet};

/// 会话权限状态注册表（`session_id → 状态`，供 SessionService 管理）。
#[derive(Debug, Default)]
pub struct SessionModeRegistry {
    states: Mutex<HashMap<String, Arc<SessionModeState>>>,
}

impl SessionModeRegistry {
    /// 会话是否已有状态记录（水合幂等判定：有记录则活跃内存态优先，
    /// 不被落盘 notice 回放覆盖）。
    pub fn has_state(&self, session_id: &str) -> bool {
        self.states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(session_id)
    }

    /// 获取（或创建）会话的状态（缺省档位 [`ApprovalTier::Auto`]）。
    pub fn state_for(&self, session_id: &str) -> Arc<SessionModeState> {
        self.states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(session_id.to_string())
            .or_insert_with(|| {
                Arc::new(SessionModeState::new_with_store(
                    ApprovalTier::default(),
                    session_id,
                    PermissionRuleStore::default(),
                ))
            })
            .clone()
    }

    /// 获取（或创建）会话状态，并按工作空间加载规则存储。
    pub fn state_for_workspace(
        &self,
        session_id: &str,
        workspace_root: &Path,
    ) -> Arc<SessionModeState> {
        self.states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(session_id.to_string())
            .or_insert_with(|| {
                Arc::new(SessionModeState::new_with_store(
                    ApprovalTier::default(),
                    session_id,
                    PermissionRuleStore::new(workspace_root.to_path_buf()),
                ))
            })
            .clone()
    }

    /// 查询会话审批档位；会话无记录时返回缺省档 [`ApprovalTier::Auto`]。
    pub fn tier_of(&self, session_id: &str) -> ApprovalTier {
        self.states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .map(|s| s.tier())
            .unwrap_or_default()
    }

    /// 切换会话审批档位。
    pub fn set_tier(&self, session_id: &str, tier: ApprovalTier) {
        self.state_for(session_id).set_tier(tier);
    }

    /// 查询会话工作流状态；会话无记录时返回 [`WorkflowState::Normal`]。
    pub fn workflow_of(&self, session_id: &str) -> WorkflowState {
        self.states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .map(|s| s.workflow())
            .unwrap_or_default()
    }

    /// 切换会话工作流状态。
    pub fn set_workflow(&self, session_id: &str, workflow: WorkflowState) {
        self.state_for(session_id).set_workflow(workflow);
    }

    /// 读取会话自定义规则集。
    pub fn rules_of(&self, session_id: &str) -> SessionRuleSet {
        self.state_for(session_id).rules()
    }

    /// 更新会话自定义规则集（落盘到工作空间数据目录）。
    pub fn set_rules(&self, session_id: &str, rules: SessionRuleSet) {
        self.state_for(session_id).set_rules(rules);
    }
}
