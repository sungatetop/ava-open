//! 会话作用域交互包装器（阶段 C）。
//!
//! `WsDirectoryRequester` / `WsPlanApprover` 是全局单例、以 `path` / `plan` 文本
//! 为键：两个会话提出相同 path / plan 文本时互相覆盖 pending 条目，且任一会话的
//! 回填都会解除另一会话的等待。包装器在**装配期**以
//! [`scoped_interactive_key`]（`<session_id>\0<原始键>`）组合键委托单例，回填路由
//! （`routes/approval.rs` 的 directory/plan reply）以同构组合键回填——会话边界
//! 即键边界，消除跨会话串扰；错误会话的回填自然落 404。
//!
//! 孤儿条目说明：取消路径（select 竞速取消胜出）会丢弃 approve/request future，
//! 单例表中留下孤儿 oneshot sender（对齐 `WsQuestionAsker` 文档化的既有行为）。
//! 组合键化后孤儿不再跨会话串扰，且同会话同键的新请求会覆盖旧孤儿；泄漏量以
//! 单次交互为界，可接受。

use std::sync::Arc;

use async_trait::async_trait;

use ava_harness::tools::ports::{DirectoryRequester, PlanApprover, PlanDecision};

/// 目录/计划 pending 组合键：`<session_id>\0<原始键>`。装配侧包装器与回填路由
/// 共用此拼接（两处必须同构，键不匹配即回填 404）。
pub fn scoped_interactive_key(session_id: &str, key: &str) -> String {
    format!("{session_id}\u{0}{key}")
}

/// 会话作用域目录授权包装：请求键 = `session_id + path`。
pub struct SessionScopedDirectoryRequester {
    pub(crate) session_id: String,
    pub(crate) inner: Arc<dyn DirectoryRequester>,
}

#[async_trait]
impl DirectoryRequester for SessionScopedDirectoryRequester {
    async fn request(&self, reason: &str, path: &str, writable: bool) -> bool {
        self.inner
            .request(
                reason,
                &scoped_interactive_key(&self.session_id, path),
                writable,
            )
            .await
    }
}

/// 会话作用域计划审批包装：审批键 = `session_id + plan`。
pub struct SessionScopedPlanApprover {
    pub(crate) session_id: String,
    pub(crate) inner: Arc<dyn PlanApprover>,
}

#[async_trait]
impl PlanApprover for SessionScopedPlanApprover {
    async fn approve(&self, plan: &str) -> PlanDecision {
        self.inner
            .approve(&scoped_interactive_key(&self.session_id, plan))
            .await
    }
}
