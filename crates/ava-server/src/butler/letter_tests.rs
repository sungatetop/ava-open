//! `letter` 模块单元测试（A1-4 信件合流的队列编排契约；经 `#[path]` 挂载）。
//!
//! `deliver` 的服务侧分支（`send_delegated` → Started/Queued/Forced 判定与
//! `cancel_steering` 转发）依赖完整 SessionService 运行时，归 T5 冒烟覆盖；
//! 此处单测收敛在队列编排核心——「follow_up 撤回 → steering meta 插话 →
//! 步间整批认领」，即 `deliver` 在 Queued 分支执行的精确操作序列
//! （SteeringQueue 直测，零 mock 管线，不触碰真实数据目录）。

use crate::steering::{PendingMessage, SteeringQueue};

/// `deliver` Queued 分支的编排序列（与 letter.rs 逐行对应）：撤回刚入
/// follow_up 的条目 → 改走 meta 插话；撤回失败（条目已被认领注入）不重复投递。
fn redeploy_as_meta(queue: &SteeringQueue, item_id: &str, brief: &str) -> bool {
    if queue.cancel(item_id) {
        queue.push_steering(PendingMessage::meta_text(brief));
        true
    } else {
        false
    }
}

#[test]
fn queued_letter_moves_from_follow_up_to_steering() {
    let queue = SteeringQueue::new();
    let item_id = queue.push_follow_up(PendingMessage::meta_text("[worker 结算] 构建完成"));
    assert_eq!(queue.queue_depth(), 1);
    assert!(redeploy_as_meta(&queue, &item_id, "[worker 结算] 构建完成"));
    // 撤回后 follow_up 清空（不占用户下一轮），插话队列持有信件（下一步边界
    // 注入，不开新轮）。
    assert!(queue.take_follow_up().is_empty());
    assert_eq!(queue.queue_depth(), 1);
    assert_eq!(queue.take_steering().len(), 1);
}

#[test]
fn cancel_miss_suppresses_redelivery() {
    let queue = SteeringQueue::new();
    let item_id = queue.push_follow_up(PendingMessage::meta_text("[心跳巡检] ..."));
    // 竞态窗口：条目已被运行中的 run 认领（take_follow_up 模拟消费）→ 撤回
    // 失败 → 不重复投递（deliver 返回 Ok，信件随本轮注入不丢失）。
    assert_eq!(queue.take_follow_up().len(), 1);
    assert!(!redeploy_as_meta(&queue, &item_id, "重复投递应被抑制"));
    assert_eq!(queue.queue_depth(), 0);
}

#[test]
fn concurrent_letters_merge_into_single_batch() {
    let queue = SteeringQueue::new();
    for i in 0..3 {
        queue.push_steering(PendingMessage::meta_text(format!("[worker 结算] 信件 {i}")));
    }
    assert_eq!(queue.queue_depth(), 3);
    // 内核 step 边界 take_steering 整批 drain：3 封并发信件 = 同一次模型输入。
    let batch = queue.take_steering();
    assert_eq!(batch.len(), 3);
    assert!(queue.is_empty());
}
