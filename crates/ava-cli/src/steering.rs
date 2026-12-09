//! CLI 本地轻量 steering 队列（M10e-3）。
//!
//! 精简自 server `steering.rs`：仅轮内插话单通道——`/review`、`/security-review`
//! 等本地 prompt 命令入队，run 每步边界经 harness `prepare_step` 钩子注入
//! （返回即出队）。无 follow-up / 撤回 / 编辑（CLI 无后台通知桥与输入框交互），
//! 队列本体由 [`crate::CliHost`] 持有，跨 run 存活。

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use ava_harness::message::AgentMessage;
use futures_util::future::BoxFuture;

/// 会话级插话队列（返回即出队）。
pub struct SteeringQueue {
    steering: Mutex<VecDeque<String>>,
}

impl Default for SteeringQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl SteeringQueue {
    pub fn new() -> Self {
        Self { steering: Mutex::new(VecDeque::new()) }
    }

    /// 入队一条轮内插话（下次 step 边界作为 user 消息注入）。
    pub fn push(&self, text: impl Into<String>) {
        self.steering
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push_back(text.into());
    }

    /// 取出全部未注入插话（返回即出队）。
    pub fn take(&self) -> Vec<AgentMessage> {
        std::mem::take(
            &mut *self.steering.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
        )
        .into_iter()
        .map(AgentMessage::user_text)
        .collect()
    }

    /// harness step 注入源（装配时挂 `config.hooks.prepare_step`）：step 边界
    /// 拉取插话（返回即出队；StepCtx 坐标本地消费无关）。
    pub fn steering_source(queue: &Arc<Self>) -> ava_harness::PrepareStep {
        let queue = Arc::clone(queue);
        Arc::new(move |_ctx: ava_harness::StepCtx| {
            let messages = queue.take();
            Box::pin(async move { messages }) as BoxFuture<'static, Vec<AgentMessage>>
        })
    }
}

#[cfg(test)]
#[path = "steering_tests.rs"]
mod tests;
