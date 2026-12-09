//! `steering` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

#[tokio::test]
async fn push_then_take_drains_and_returns_user_messages() {
    let queue = Arc::new(SteeringQueue::new());
    queue.push("先看 A 文件");
    queue.push("再看 B 文件");
    let source = SteeringQueue::steering_source(&queue);
    let ctx = ava_harness::StepCtx { next_seq: 0, turn: 1, step: 1 };
    let taken = source(ctx).await;
    assert_eq!(taken.len(), 2);
    assert!(matches!(&taken[0], AgentMessage::User(_)));
    // 返回即出队：二次注入为空。
    let ctx = ava_harness::StepCtx { next_seq: 2, turn: 1, step: 2 };
    assert!(source(ctx).await.is_empty());
}
