//! 真实渠道集成测试（不 mock、不使用假路由）。
//!
//! 使用真实平台凭据（飞书 / 钉钉 / 微信）验证适配器与真实平台的连通性：
//! - `test_connection`：真实调用平台 API 校验凭据（飞书 tenant_access_token、
//!   钉钉 accessToken；微信校验 ilinkai token 存在）。
//! - `start`/`stop`：真实建立长连接（飞书 Lark WebSocket、钉钉 Stream WebSocket、
//!   微信 ilinkai 长轮询）后干净关闭，确认整条链路可连通。
//!
//! 运行方式：设置 `AVA_TEST_CHANNEL_CONFIG` 指向配置 JSON（结构见
//! [`ava_channel::adapter::ChannelConfig`]）：
//! ```powershell
//! $env:AVA_TEST_CHANNEL_CONFIG = "<data-dir>\ava_connect_config.json"
//! cargo test -p ava-channel --test real_connect
//! ```
//! 未设置环境变量时各测试打印 `[SKIP]` 后直接通过（默认 CI 无需真实凭据）。

use std::sync::Arc;
use std::time::Duration;

use ava_channel::adapter::dingtalk::DingTalkAdapter;
use ava_channel::adapter::feishu::FeishuAdapter;
use ava_channel::adapter::wechat::WechatAdapter;
use ava_channel::adapter::{ChannelAdapter, ChannelConfig};
use ava_channel::ChannelKind;

/// 读取真实配置；未设置 `AVA_TEST_CHANNEL_CONFIG` 时返回 `None`（跳过）。
fn load_config() -> Option<ChannelConfig> {
    let path = std::env::var("AVA_TEST_CHANNEL_CONFIG").ok()?;
    let text = std::fs::read_to_string(&path).ok()?;
    serde_json::from_str(&text).ok()
}

const SKIP_MSG: &str = "[SKIP] AVA_TEST_CHANNEL_CONFIG not set; skipping real-channel test";

#[tokio::test]
async fn wechat_connects_with_ava_token() {
    let Some(cfg) = load_config() else {
        eprintln!("{SKIP_MSG}");
        return;
    };
    let Some(conf) = cfg.wechat.as_ref().filter(|c| c.is_enabled) else {
        eprintln!("[SKIP] wechat disabled in config");
        return;
    };
    let adapter = WechatAdapter::new(conf.clone());
    assert_eq!(adapter.channel(), ChannelKind::new(ChannelKind::WECHAT));
    adapter
        .test_connection()
        .await
        .expect("wechat token should be valid");
}

#[tokio::test]
async fn dingtalk_connects_with_ava_credentials() {
    let Some(cfg) = load_config() else {
        eprintln!("{SKIP_MSG}");
        return;
    };
    let Some(conf) = cfg.dingtalk.as_ref().filter(|c| c.is_enabled) else {
        eprintln!("[SKIP] dingtalk disabled in config");
        return;
    };
    let adapter = DingTalkAdapter::new(conf.clone());
    assert_eq!(adapter.channel(), ChannelKind::new(ChannelKind::DINGTALK));
    adapter
        .test_connection()
        .await
        .expect("dingtalk accessToken fetch should succeed against real API");
}

#[tokio::test]
async fn feishu_connects_with_ava_credentials() {
    let Some(cfg) = load_config() else {
        eprintln!("{SKIP_MSG}");
        return;
    };
    let Some(conf) = cfg.feishu.as_ref().filter(|c| c.is_enabled) else {
        eprintln!("[SKIP] feishu disabled in config");
        return;
    };
    let adapter = FeishuAdapter::new(conf.clone());
    assert_eq!(adapter.channel(), ChannelKind::new(ChannelKind::FEISHU));
    adapter
        .test_connection()
        .await
        .expect("feishu tenant_access_token fetch should succeed against real API");
}

/// 真实长连接冒烟：start → 保持数秒（后台任务建立真实连接）→ stop。
/// 验证链路可建立且可干净关闭，不发送任何用户可见消息。
#[tokio::test(flavor = "multi_thread")]
async fn channels_start_and_stop_cleanly() {
    let Some(cfg) = load_config() else {
        eprintln!("{SKIP_MSG}");
        return;
    };

    if let Some(conf) = cfg.feishu.as_ref().filter(|c| c.is_enabled) {
        let adapter = Arc::new(FeishuAdapter::new(conf.clone()));
        adapter.start().await.expect("feishu start");
        tokio::time::sleep(Duration::from_secs(8)).await;
        adapter.stop().await.expect("feishu stop");
    }

    if let Some(conf) = cfg.dingtalk.as_ref().filter(|c| c.is_enabled) {
        let adapter = Arc::new(DingTalkAdapter::new(conf.clone()));
        adapter.start().await.expect("dingtalk start");
        tokio::time::sleep(Duration::from_secs(8)).await;
        adapter.stop().await.expect("dingtalk stop");
    }

    if let Some(conf) = cfg.wechat.as_ref().filter(|c| c.is_enabled) {
        let adapter = Arc::new(WechatAdapter::new(conf.clone()));
        adapter.start().await.expect("wechat start");
        tokio::time::sleep(Duration::from_secs(8)).await;
        adapter.stop().await.expect("wechat stop");
    }
}
