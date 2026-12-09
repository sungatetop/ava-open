//! `wechat` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn adapter() -> WechatAdapter {
    WechatAdapter::new(WechatConfig::default())
}

#[tokio::test]
async fn stream_delta_sends_first_and_accumulates_rest() {
    let adapter = adapter();
    // 首个增量：发送 GENERATING 预览。
    let first = adapter.plan_stream_send("u1", "你好").await;
    let (client_id, text) = first.expect("first send");
    assert!(client_id.starts_with("ava-"));
    assert_eq!(text, "你好");
    // 后续增量：仅累计，不再发送（避免独立气泡刷屏）。
    assert!(adapter.plan_stream_send("u1", "，世界").await.is_none());
    {
        let streams = adapter.streams.lock().await;
        let st = streams.get("u1").expect("stream state");
        assert_eq!(st.text, "你好，世界");
        assert_eq!(st.client_id, client_id, "同一流复用同一预览 client_id");
        assert!(st.started);
    }
    // 越过任意时长后仍不发送（每流仅首条）。
    assert!(adapter.plan_stream_send("u1", "！").await.is_none());
    let streams = adapter.streams.lock().await;
    assert_eq!(streams.get("u1").expect("stream state").text, "你好，世界！");
}

#[tokio::test]
async fn stream_targets_are_isolated() {
    let adapter = adapter();
    assert!(adapter.plan_stream_send("u1", "a").await.is_some());
    // 新目标独立建流（首个增量必发送）。
    let second = adapter.plan_stream_send("u2", "b").await.expect("u2 first");
    assert_ne!(second.0, {
        let streams = adapter.streams.lock().await;
        streams.get("u1").expect("u1").client_id.clone()
    });
}

#[tokio::test]
async fn clear_stream_state_removes_entry() {
    let adapter = adapter();
    assert!(adapter.plan_stream_send("u1", "x").await.is_some());
    adapter.clear_stream_state("u1").await.expect("clear");
    assert!(adapter.streams.lock().await.get("u1").is_none());
}
