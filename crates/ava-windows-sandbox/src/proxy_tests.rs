//! `proxy` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[tokio::test]
async fn proxy_denies_blacklisted() {
    let proxy = Arc::new(ConnectProxy::bind(0).await.unwrap());
    proxy.update_domains(&["evil.com".into()]);
    proxy.spawn();

    let port = proxy.local_port();
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream
        .write_all(b"CONNECT evil.com:443 HTTP/1.1\r\nHost: evil.com\r\n\r\n")
        .await
        .unwrap();
    let mut buf = vec![0u8; 256];
    let n = stream.read(&mut buf).await.unwrap();
    let resp = String::from_utf8_lossy(&buf[..n]);
    assert!(resp.contains("403"), "expected 403, got: {resp}");
    assert_eq!(proxy.stats().denied(), 1);
}

#[tokio::test]
async fn proxy_forwards_non_blacklisted() {
    let proxy = Arc::new(ConnectProxy::bind(0).await.unwrap());
    proxy.update_domains(&["evil.com".into()]);
    proxy.spawn();

    let port = proxy.local_port();
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream
        .write_all(b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com\r\n\r\n")
        .await
        .unwrap();
    let mut buf = vec![0u8; 256];
    let n = stream.read(&mut buf).await.unwrap();
    let resp = String::from_utf8_lossy(&buf[..n]);
    assert!(resp.contains("200"), "expected 200, got: {resp}");
}
