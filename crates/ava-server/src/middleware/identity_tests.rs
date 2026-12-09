//! `identity` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::Identity;
use axum::extract::FromRequestParts;

const UID: &str = "d3b07384-d9a0-4c62-8b40-2f5c8a1b9e77";

#[test]
fn identity_builds_partition_under_users_root() {
    let dir = std::path::Path::new("/tmp/ava-identity-base");
    let identity = Identity::new(dir, UID).unwrap();
    assert_eq!(identity.uid(), UID);
    assert_eq!(
        identity.partition().root(),
        dir.join("users").join(UID),
        "分区根 = <data_dir>/users/<uid>"
    );
}

#[test]
fn identity_rejects_invalid_uid_fail_closed() {
    let dir = std::path::Path::new("/tmp/ava-identity-base");
    // uid 来自 validate_token（登录侧保证合法）；非法 uid 必须拒绝而非回退公共根。
    assert!(Identity::new(dir, "../escape").is_err());
    assert!(Identity::new(dir, "").is_err());
}

#[tokio::test]
async fn extractor_rejects_missing_identity_with_401() {
    let (mut parts, _) = axum::http::Request::<()>::new(()).into_parts();
    let rejection = Identity::from_request_parts(&mut parts, &())
        .await
        .unwrap_err();
    assert_eq!(rejection.status(), axum::http::StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn extractor_returns_injected_identity() {
    let (mut parts, _) = axum::http::Request::<()>::new(()).into_parts();
    let dir = std::path::Path::new("/tmp/ava-identity-base");
    let identity = Identity::new(dir, "5f1e5d3c-9b2a-4d7e-8c6f-1a2b3c4d5e6f").unwrap();
    parts.extensions.insert(identity.clone());
    let extracted = Identity::from_request_parts(&mut parts, &()).await.unwrap();
    assert_eq!(extracted, identity, "提取器返回注入的身份实例");
}
