//! notification 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 覆盖聚合裁决：首条直发、窗口内合并抑制、窗口到期 flush 合并摘要；以及
//! 对话流回复（`butler_conversation`）永不聚合、逐条直发。
//! 短窗口（50ms）注入 + broadcast 订阅断言，不触碰真实数据目录。

use serial_test::serial;
use std::time::Duration;

use serde_json::{json, Value};

use super::Notifier;

/// 主动通知类事件（聚合生效的事件类）。
fn notice(title: &str) -> Value {
    json!({
        "type": "butler_notice",
        "level": "L2",
        "title": title,
        "body": format!("{title} 的正文"),
        "session_id": Value::Null,
        "ts": "0",
    })
}

#[tokio::test]
#[serial]
async fn first_notice_delivered_and_later_merged_then_flushed() {
    let (tx, mut rx) = tokio::sync::broadcast::channel::<Value>(8);
    let notifier = Notifier::with_window(tx, Duration::from_millis(50));

    // 首条：立即广播。
    assert_eq!(
        notifier.deliver(notice("任务 A 完成")),
        super::Decision::Delivered
    );
    let first = rx.try_recv().unwrap();
    assert_eq!(first["title"], "任务 A 完成");
    assert_eq!(first["aggregated"], Value::Null);

    // 窗口内后续：合并抑制，不广播。
    assert_eq!(
        notifier.deliver(notice("任务 B 完成")),
        super::Decision::Merged
    );
    assert_eq!(
        notifier.deliver(notice("任务 C 完成")),
        super::Decision::Merged
    );
    assert!(rx.try_recv().is_err(), "合并期间不应有任何广播");

    // 窗口到期：flush 合并摘要（1 首条 + 2 合并）。
    tokio::time::sleep(Duration::from_millis(120)).await;
    let summary = rx.try_recv().unwrap();
    assert_eq!(summary["title"], "任务 A 完成 等 3 条更新");
    assert_eq!(summary["aggregated"], true);
    assert!(summary["body"]
        .as_str()
        .unwrap()
        .contains("任务 B 完成；任务 C 完成"));
    // flush 后桶清空：下一条又是首条直发。
    assert_eq!(
        notifier.deliver(notice("任务 D 完成")),
        super::Decision::Delivered
    );
}

#[tokio::test]
#[serial]
async fn conversation_events_are_never_aggregated() {
    let (tx, mut rx) = tokio::sync::broadcast::channel::<Value>(8);
    // 窗口取长值：若对话流误入聚合，第二条必然返回 Merged。
    let notifier = Notifier::with_window(tx, Duration::from_secs(60));
    let conversation = |content: &str| {
        json!({
            "type": "butler_conversation",
            "entry": {"id": content, "role": "butler", "content": content},
        })
    };

    assert_eq!(
        notifier.deliver(conversation("收到，我看一下")),
        super::Decision::Delivered
    );
    assert_eq!(
        notifier.deliver(conversation("已完成：已构建")),
        super::Decision::Delivered
    );
    // 两条都必须即时广播（聊天语义：一问一答逐条可见，不做合并抑制）。
    assert_eq!(rx.try_recv().unwrap()["entry"]["content"], "收到，我看一下");
    assert_eq!(rx.try_recv().unwrap()["entry"]["content"], "已完成：已构建");
    assert!(rx.try_recv().is_err(), "对话流不应产生任何合并摘要");
}

#[tokio::test]
#[serial]
async fn flush_without_merges_is_silent_and_bucket_cleared() {
    let (tx, mut rx) = tokio::sync::broadcast::channel::<Value>(8);
    let notifier = Notifier::with_window(tx, Duration::from_millis(40));
    assert_eq!(
        notifier.deliver(notice("单条通知")),
        super::Decision::Delivered
    );
    assert_eq!(rx.try_recv().unwrap()["title"], "单条通知");
    tokio::time::sleep(Duration::from_millis(90)).await;
    // 无合并项：flush 静默（不发摘要），桶已清空。
    assert!(rx.try_recv().is_err());
    assert_eq!(
        notifier.deliver(notice("再来一条")),
        super::Decision::Delivered
    );
}

#[tokio::test]
#[serial]
async fn flush_summary_persists_to_notices_jsonl() {
    use crate::butler::notices::{load_window_in, NOTICES_FILE};
    use std::fs;

    let dir = std::env::temp_dir().join(format!("ava_notifier_flush_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let (tx, mut rx) = tokio::sync::broadcast::channel::<Value>(8);
    let notifier = Notifier::with_window(tx, Duration::from_millis(40))
        .with_notices(crate::seat::SeatSlot::new(), dir.clone());

    assert_eq!(
        notifier.deliver(notice("任务 A 完成")),
        super::Decision::Delivered
    );
    assert_eq!(
        notifier.deliver(notice("任务 B 完成")),
        super::Decision::Merged
    );
    tokio::time::sleep(Duration::from_millis(120)).await;
    let _summary = rx.try_recv().unwrap();

    // 广播同时落盘：信箱历史可回读（含稳定 id）。
    let (entries, has_more) =
        load_window_in(&ava_harness::transcript::UserPartition::public(&dir), 0, 10);
    assert_eq!(entries.len(), 1);
    assert!(!has_more);
    assert_eq!(entries[0].title, "任务 A 完成 等 2 条更新");
    assert_eq!(entries[0].level, "L2");
    assert_eq!(entries[0].session_id, None);
    assert!(dir
        .join(crate::butler::BUTLER_DIR)
        .join(NOTICES_FILE)
        .exists());
    let _ = fs::remove_dir_all(&dir);
}
