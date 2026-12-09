//! `manager` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::adapter::{ChannelCapabilities, WechatConfig};
use crate::adapter::wechat::WechatAdapter;

#[tokio::test]
async fn register_and_query() {
    let manager = ChannelManager::new();
    manager.register(Arc::new(WechatAdapter::new(WechatConfig {
        is_enabled: true,
        token: Some("t@im.bot:x".into()),
        base_url: None,
        ilink_user_id: None,
    })));
    assert_eq!(manager.channels(), vec![ChannelKind::new(ChannelKind::WECHAT)]);
    assert!(manager.get_adapter(&ChannelKind::new(ChannelKind::WECHAT)).is_some());
    assert!(manager.get_adapter(&ChannelKind::new(ChannelKind::FEISHU)).is_none());
    // 未注册平台启动返回配置错误
    let err = manager.start(ChannelKind::new(ChannelKind::FEISHU)).await.unwrap_err();
    assert!(matches!(err, ChannelError::Config(_)));
    let _caps: ChannelCapabilities = ChannelCapabilities::default();
}
