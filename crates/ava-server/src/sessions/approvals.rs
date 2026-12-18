//! 会话审批/提问跟踪表（自 `sessions.rs` 拆出的 `approvals` 子模块）。
//!
//! 本模块承载 [`SessionService`] 的未决审批/提问事件表管理：登记（广播前）、
//! 快照（REST 恢复）、按 call_id / 按键 / 按工具名移除（回填成功与 Deny 兜底）、
//! 清空（回合结束/中断）。表本体 `pending_approvals` 现位于 `SessionRuntime`
//! （S5 抽取），此处经 `impl SessionService` 访问（后代模块可见其私有字段）。
//!
//! 终态广播（`ApprovalResolved`）：任一收敛路径（人工回填、回合取消/中断、
//! run 收尾清扫、陈旧回填兜底）必发一条，前端凭 `kind` + `key` 精确收卡——
//! 对齐 dsh `approval/asked` ↔ `approval/decided` 必闭合审计对的前端形态。

use super::*;

/// 未决条目的收敛键（[`SessionEvent::ApprovalResolved`] 的 `kind` + `key`）：
/// 审批/提问以 `tool_call_id`、目录授权以 `path`、计划以 plan 文本为键。
/// 无法定位键的条目（无 `tool_call_id` 的审批请求，前端本就无法回填）返回 `None`。
pub(super) fn pending_entry_key(event: &SessionEvent) -> Option<(&'static str, String)> {
    match event {
        SessionEvent::PermissionRequired { request } => request
            .tool_call_id
            .as_ref()
            .map(|id| ("approval", id.clone())),
        SessionEvent::QuestionRequested { tool_call_id, .. } => {
            Some(("question", tool_call_id.clone()))
        }
        SessionEvent::DirectoryRequested { path, .. } => Some(("directory", path.clone())),
        SessionEvent::PlanProposed { plan } => Some(("plan", plan.clone())),
        _ => None,
    }
}

impl SessionService {
    /// 会话未决审批/提问事件快照（供 `GET /v1/sessions/{id}/approvals` 恢复）。
    pub fn pending_approval_events(&self, id: &str) -> Vec<SessionEvent> {
        self.runtime
            .pending_approvals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .cloned()
            .unwrap_or_default()
    }

    /// 会话未消费队列条目快照（供 `GET /v1/sessions/{id}/queue` 恢复，B-3）。
    ///
    /// 句柄已装载时直接读常驻队列（内存权威）；未装载时按 journal 重放重建
    /// （与 `handle_assembly` 的恢复口径同源），不为此拉起句柄——刷新页面不应
    /// 触发会话装配。meta 通知类条目不返回（非用户可见排队消息）。
    pub async fn queue_snapshot(
        &self,
        partition: &ava_harness::transcript::UserPartition,
        id: &str,
    ) -> Vec<crate::steering::QueueSnapshotEntry> {
        if let Some(handle) = self.runtime.run_host.get().and_then(|h| h.handle(id)) {
            if let Some(queue) = &handle.steering {
                return queue.snapshot();
            }
        }
        // 未装载：从 transcript 重放 journal（只读，不建句柄）。
        let Some(path) = find_session_path(partition, id) else {
            return Vec::new();
        };
        let Ok(items) = Self::read_deduped_items(&path) else {
            return Vec::new();
        };
        crate::session_run::queue_journal::rebuild_queue(&items).snapshot()
    }

    /// 登记未决审批/提问事件（M10c-3 起统一经 emitter 桥维护）。
    pub(crate) fn track_pending_approval(
        table: &std::sync::Mutex<HashMap<String, Vec<SessionEvent>>>,
        id: &str,
        event: &SessionEvent,
    ) {
        table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(id.to_string())
            .or_default()
            .push(event.clone());
    }

    /// 清空会话未决表（回合结束 / 中断时，任何残留均为陈旧条目）。
    pub(super) fn clear_pending_approvals(&self, id: &str) {
        Self::clear_pending_table(&self.runtime.pending_approvals, id);
    }

    /// [`Self::clear_pending_approvals`] 的关联函数形态（spawn 任务 / emitter 桥
    /// 内以克隆的 Arc 调用，避免捕获非 `'static` 的 `&self`）。
    pub(crate) fn clear_pending_table(
        table: &std::sync::Mutex<HashMap<String, Vec<SessionEvent>>>,
        id: &str,
    ) {
        table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
    }

    /// 按工具调用 id（审批 `tool_call_id` / 提问 `tool_call_id`）移除未决事件。
    ///
    /// 全表扫描：tool_call_id 为引擎生成的唯一 id，跨会话不冲突。
    /// 供 `POST /v1/approvals/reply` / `POST /v1/questions/answer` 回填后调用
    /// （匹配与否均调用：陈旧条目随回填兜底收敛，消除幻影卡）。
    /// 返回被移除条目所属的会话 id（调用方据此广播 [`SessionEvent::ApprovalResolved`]）。
    pub fn resolve_pending_by_call_id(&self, tool_call_id: &str) -> Vec<String> {
        let mut pending = self
            .runtime
            .pending_approvals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut owners = Vec::new();
        for (session_id, events) in pending.iter_mut() {
            let before = events.len();
            events.retain(|e| match e {
                SessionEvent::PermissionRequired { request } => {
                    request.tool_call_id.as_deref() != Some(tool_call_id)
                }
                SessionEvent::QuestionRequested {
                    tool_call_id: id, ..
                } => id != tool_call_id,
                _ => true,
            });
            if events.len() != before {
                owners.push(session_id.clone());
            }
        }
        owners
    }

    /// 只读窥探未决审批的归属会话（不移除）：`POST /v1/approvals/reply` 回填前
    /// 做 session_id 归属校验（不一致 409，防止跨会话代批）。
    pub fn peek_pending_owners_by_call_id(&self, tool_call_id: &str) -> Vec<String> {
        let pending = self
            .runtime
            .pending_approvals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut owners = Vec::new();
        for (session_id, events) in pending.iter() {
            let hit = events.iter().any(|e| match e {
                SessionEvent::PermissionRequired { request } => {
                    request.tool_call_id.as_deref() == Some(tool_call_id)
                }
                SessionEvent::QuestionRequested {
                    tool_call_id: id, ..
                } => id == tool_call_id,
                _ => false,
            });
            if hit {
                owners.push(session_id.clone());
            }
        }
        owners
    }

    /// 按键（目录授权 `path` / 计划审批 `plan` 文本）移除未决事件。
    /// 供 `POST /v1/directory/reply` / `POST /v1/plan/reply` 回填后调用
    /// （匹配与否均调用：陈旧条目随回填兜底收敛）。返回被移除条目所属的会话 id。
    pub fn resolve_pending_by_key(&self, key: &str) -> Vec<String> {
        let mut pending = self
            .runtime
            .pending_approvals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut owners = Vec::new();
        for (session_id, events) in pending.iter_mut() {
            let before = events.len();
            events.retain(|e| match e {
                SessionEvent::DirectoryRequested { path, .. } => path != key,
                SessionEvent::PlanProposed { plan } => plan != key,
                _ => true,
            });
            if events.len() != before {
                owners.push(session_id.clone());
            }
        }
        owners
    }

    /// 清空会话未决表并逐条广播 `cancelled` 终态（中断 / 停止路径）：回合取消
    /// 后任何残留待决均为陈旧条目（对齐 dsh abort 即 `cancelled` 语义），前端
    /// 凭 [`SessionEvent::ApprovalResolved`] 立即收卡；晚到回填随登记清理一并 404。
    pub(crate) fn resolve_all_pending(&self, id: &str, outcome: &str) {
        let drained = self
            .runtime
            .pending_approvals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id)
            .unwrap_or_default();
        for stale in &drained {
            if let Some((kind, key)) = pending_entry_key(stale) {
                self.send_session_event(
                    id,
                    SessionEvent::ApprovalResolved {
                        kind: kind.to_string(),
                        key,
                        outcome: outcome.to_string(),
                    },
                );
            }
        }
    }

    /// 会话级单事件直投（live 广播，不维护未决表）：`ApprovalResolved` 终态
    /// 通知等仅展示事件经此下发，与 `session_broadcast` 桥的 pending 维护解耦。
    /// `pub`：routes 模块位于 bin crate（main.rs 自带 `mod routes`）。
    pub fn send_session_event(&self, id: &str, event: SessionEvent) {
        if let Some(tx) = self
            .runtime
            .broadcast
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
        {
            let _ = tx.send(event);
        }
    }
}
