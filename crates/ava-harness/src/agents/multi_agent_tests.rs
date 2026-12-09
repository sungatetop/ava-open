//! `multi_agent` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

/// 端口契约的 dyn 兼容性验证：经 `Arc<dyn MultiAgentHost>` 注入消费
/// （群聊唤醒链路的实际用法）。
struct StubHost;

impl MultiAgentHost for StubHost {
    fn spawn_member<'a>(
        &'a self,
        spec: MemberSpec,
    ) -> Pin<Box<dyn Future<Output = Result<TurnHandle, String>> + Send + 'a>> {
        Box::pin(async move {
            Ok(TurnHandle {
                session_id: spec.session_id,
                disposition: TurnDisposition::Started,
            })
        })
    }
}

#[tokio::test]
async fn spawn_member_via_dyn_object() {
    let host: std::sync::Arc<dyn MultiAgentHost> = std::sync::Arc::new(StubHost);
    let handle = host
        .spawn_member(MemberSpec {
            session_id: "s1".into(),
            text: "唤醒".into(),
            model: None,
            kind: MemberKind::Default,
        })
        .await
        .expect("stub host succeeds");
    assert_eq!(
        handle,
        TurnHandle {
            session_id: "s1".into(),
            disposition: TurnDisposition::Started,
        }
    );
}