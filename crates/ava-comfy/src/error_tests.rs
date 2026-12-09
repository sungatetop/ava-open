//! `error` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 连接失败分类：纯源链分类器以合成 io 错误直测；refused 走真实 reqwest
//! 往返（绑定端口后即刻释放 → 无监听者必拒），断言文案含定位 URL 与
//! 可操作指引（工具面直接透传 `to_string`，无需另行拼装）。

use super::*;
use crate::client::ComfyClient;
use crate::config::ComfyConfig;

#[test]
fn classify_source_matches_io_kinds_and_dns_message() {
    let refused = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
    let source: &(dyn std::error::Error + 'static) = &refused;
    assert_eq!(
        ConnectFailure::classify_source(Some(source)),
        ConnectFailure::Refused
    );
    // DNS 解析失败：std 的 getaddrinfo 错误统一携带该文案（跨平台一致）。
    let dns = std::io::Error::other(
        "failed to lookup address information: Temporary failure in name resolution",
    );
    let source: &(dyn std::error::Error + 'static) = &dns;
    assert_eq!(
        ConnectFailure::classify_source(Some(source)),
        ConnectFailure::Dns
    );
    let reset = std::io::Error::from(std::io::ErrorKind::ConnectionReset);
    let source: &(dyn std::error::Error + 'static) = &reset;
    assert_eq!(
        ConnectFailure::classify_source(Some(source)),
        ConnectFailure::Other
    );
    assert_eq!(ConnectFailure::classify_source(None), ConnectFailure::Other);
}

#[tokio::test]
async fn connection_refused_renders_actionable_guidance() {
    // 占用后即刻释放端口：端口无监听者，连接必被拒（确定性，不依赖外网）。
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let client = ComfyClient::new(ComfyConfig::new(format!("http://{addr}"))).unwrap();
    let error = client.system_stats().await.unwrap_err();
    assert!(
        matches!(
            error,
            ComfyError::Connection { kind: ConnectFailure::Refused, .. }
        ),
        "got {error:?}"
    );
    let text = error.to_string();
    assert!(text.contains("ComfyUI 连接失败（connect refused）"), "{text}");
    assert!(text.contains(&format!("http://{addr}/system_stats")), "{text}");
    assert!(text.contains("设置 → ComfyUI 连接"), "{text}");
}
