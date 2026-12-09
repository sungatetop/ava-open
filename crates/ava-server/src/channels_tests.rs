//! `channels` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use ava_channel::bus::ChannelEvent;
use ava_channel::model::{ChannelSender, ConversationKind};
use ava_channel::OutboundEvent;
use ava_harness::tools::ports::{DirectoryRequester, PlanApprover, QuestionAsker};
use ava_toolkit::{ExpertAgentStore, ExpertDef, ExpertInput, ExpertSource};
use serial_test::serial;

#[test]
#[serial]
fn channel_status_unconfigured_reports_not_configured() {
    let dir = std::env::temp_dir().join(format!("ava_channels_status_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let service = ChannelService::new(
        &dir,
        Arc::new(RwLock::new(None)),
        crate::seat::SeatSlot::new(),
    );
    for name in [
        ChannelKind::WECHAT,
        ChannelKind::DINGTALK,
        ChannelKind::FEISHU,
    ] {
        let kind = ChannelKind::new(name);
        let status = channel_status(&service, kind);
        assert_eq!(status["connectionState"], "not_configured");
        assert_eq!(status["registered"], false);
        assert_eq!(status["enabled"], false);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn channel_status_feishu_pending_before_ws_connected() {
    let dir = std::env::temp_dir().join(format!(
        "ava_channels_status_pending_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let service = ChannelService::new(
        &dir,
        Arc::new(RwLock::new(None)),
        crate::seat::SeatSlot::new(),
    );
    let config = ChannelConfigFile {
        feishu: Some(FeishuConfig {
            app_id: "cli_test".to_string(),
            app_secret: Some("secret".to_string()),
            is_enabled: true,
            ..FeishuConfig::default()
        }),
        ..ChannelConfigFile::default()
    };
    service.set_config(config, &ChannelSecrets::default()).await;
    let status = channel_status(&service, ChannelKind::new(ChannelKind::FEISHU));
    assert_eq!(status["registered"], true);
    assert_eq!(status["enabled"], true);
    // 已注册启用但 WS 长连接尚未建立 → 待生效（pending，非报错）。
    assert_eq!(status["connectionState"], "pending");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn restore_session_tools_rebuilds_channel_info() {
    let dir = std::env::temp_dir().join(format!("ava_channels_restore_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let service = ChannelService::new(
        &dir,
        Arc::new(RwLock::new(None)),
        crate::seat::SeatSlot::new(),
    );
    service
        .bindings
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .bind("feishu:default:oc_grp", "sess_bound");

    // 已绑定会话：恢复出 ChannelInfo 工具，默认渠道随绑定键回填
    // （manager 无适配器 → 零参数调用报「渠道 feishu 未启用」即为佐证）。
    let tools = service.restore_session_tools("sess_bound");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].definition().name, "ChannelInfo");
    let call = ava_providers::ToolCall {
        id: "t".into(),
        name: tools[0].definition().name,
        arguments: serde_json::json!({"action": "members"}),
    };
    let err = tools[0]
        .execute(
            &call,
            &tokio_util::sync::CancellationToken::new(),
            Arc::new(|_| {}),
        )
        .await
        .unwrap_err()
        .message;
    assert!(err.contains("feishu"), "unexpected error: {err}");

    // 未绑定会话 → 空恢复。
    assert!(service.restore_session_tools("sess_unknown").is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

// ── send 失败回执测试的最小会话 fixture（自包含，不依赖 sessions 测试模块）──

struct NoAsk;
#[async_trait::async_trait]
impl QuestionAsker for NoAsk {
    async fn ask(
        &self,
        _message: &str,
        _schema: &serde_json::Value,
        _tool_call_id: &str,
    ) -> String {
        "跳过".into()
    }
}

struct NoDir;
#[async_trait::async_trait]
impl DirectoryRequester for NoDir {
    async fn request(&self, _reason: &str, _path: &str, _writable: bool) -> bool {
        false
    }
}

struct NoPlan;
#[async_trait::async_trait]
impl PlanApprover for NoPlan {
    async fn approve(&self, _plan: &str) -> ava_harness::tools::ports::PlanDecision {
        ava_harness::tools::ports::PlanDecision::rejected(None)
    }
}

struct NoExperts;
impl ExpertAgentStore for NoExperts {
    fn list(&self, _source: Option<ExpertSource>) -> Vec<ExpertDef> {
        vec![]
    }
    fn get(&self, _agent_type: &str) -> Option<ExpertDef> {
        None
    }
    fn search(&self, _query: &str) -> Vec<ExpertDef> {
        vec![]
    }
    fn create(&self, _input: ExpertInput) -> Result<ExpertDef, String> {
        Err("test stub".into())
    }
}

/// 离线最小 SessionService：空依赖 stub + 空 provider 路由（测试的 send 在
/// 句柄装配处即确定性失败，不触引擎/provider），落盘均在调用方给定的临时目录。
fn minimal_session_service(dir: &std::path::Path) -> Arc<SessionService> {
    let ws = dir.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    Arc::new(SessionService::new(
        dir.to_path_buf(),
        crate::seat::SeatSlot::new(),
        &ava_harness::transcript::UserPartition::public(dir),
        ws.clone(),
        Arc::new(std::sync::Mutex::new(
            crate::providers::ProviderRouter::new(),
        )),
        vec![],
        /*creative_manager*/ None,
        Arc::new(crate::acp::permissions::DenyApprover),
        Arc::new(NoAsk),
        Arc::new(NoDir),
        Arc::new(NoPlan),
        "test:mock".into(),
        Arc::new(NoExperts),
        Arc::new(crate::mcp::McpManager::new(
            &ws, /*workspace_trusted*/ false,
        )),
        Arc::new(crate::plugins::PluginManager::new(dir, &ws)),
        /*skill_catalog*/ None,
        /*skill_learning*/ None,
        Arc::new(std::sync::Mutex::new(
            crate::trust::WorkspaceTrustStore::new(dir)
                .unwrap_or_else(|e| panic!("trust init failed: {e}")),
        )),
    ))
}

/// send 失败回执：`sessions.send` Err（忙拒绝为主场景：渠道 meta 经
/// context 注入，忙时不可插话恒 Err；此处以「绑定指向未知会话」构造
/// 确定性 Err，不触引擎路径）→ 出站总线收到固定文案回执 Message，
/// origin 三元组与入站消息一致，错误细节仅留日志。
#[tokio::test]
async fn send_failure_publishes_receipt_to_channel() {
    let dir =
        std::env::temp_dir().join(format!("ava_channels_send_receipt_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let service = ChannelService::new(
        &dir,
        Arc::new(RwLock::new(None)),
        crate::seat::SeatSlot::new(),
    );
    service.attach_sessions(minimal_session_service(&dir));
    // 绑定指向不存在的会话：send 在句柄装配处确定性失败。
    service
        .bindings
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .bind("feishu:default:oc_1", "sess_missing");
    let mut rx = service.bus.take_receiver().expect("receiver");

    let router: Arc<dyn ChannelRouter> = Arc::new(service.clone_router());
    router
        .dispatch_inbound(InboundMessage::new(
            ChannelKind::new(ChannelKind::FEISHU),
            "default",
            "om_1",
            "oc_1",
            ConversationKind::Direct,
            ChannelSender {
                id: "ou_1".into(),
                display_name: None,
                tenant_id: None,
                raw: None,
            },
            "hello",
            serde_json::json!({}),
        ))
        .await;

    // 回执：固定文案 + 与入站消息一致的 origin 三元组。
    match rx.recv().await.expect("event") {
        ChannelEvent::Outbound(evt) => match *evt {
            OutboundEvent::Send(m) => {
                assert_eq!(m.content, CHANNEL_SEND_FAILURE_TEXT);
                assert_eq!(m.channel.as_str(), ChannelKind::FEISHU);
                assert_eq!(m.account_id, "default");
                assert_eq!(m.target_id, "oc_1");
            }
            other => panic!("unexpected event: {other:?}"),
        },
        other => panic!("unexpected channel event: {other:?}"),
    }
    // 通道内无多余事件。
    assert!(rx.try_recv().is_err());
    let _ = std::fs::remove_dir_all(&dir);
}
