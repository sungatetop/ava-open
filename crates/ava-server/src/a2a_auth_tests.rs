//! a2a_auth 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use axum::http::{HeaderMap, HeaderValue};
use serial_test::serial;

use ava_a2a::{AuthContext, AuthContextExtractor, AuthPrincipal, Authenticator};

use super::{AvaA2aExtractor, AvaInstanceAuthenticator};

const TOKEN: &str = "tok-a2a-shared";

fn bearer_context(token: &str, instance_id: Option<&str>) -> AuthContext {
    let mut context = AuthContext::new("bearer".to_string(), token.to_string());
    if let Some(id) = instance_id {
        context = context.with_metadata("instance_id".to_string(), id.to_string());
    }
    context
}

#[tokio::test]
#[serial]
async fn valid_token_yields_reported_instance_id() {
    let authenticator = AvaInstanceAuthenticator::new(vec![TOKEN.to_string()]);
    let context = bearer_context(TOKEN, Some("inst-alpha"));

    let principal = authenticator.authenticate(&context).await.unwrap();

    assert_eq!(principal.id, "inst-alpha");
    assert_eq!(principal.scheme, "bearer");
}

#[tokio::test]
#[serial]
async fn valid_token_without_instance_header_defaults_to_external() {
    let authenticator = AvaInstanceAuthenticator::new(vec![TOKEN.to_string()]);
    let context = bearer_context(TOKEN, None);

    let principal = authenticator.authenticate(&context).await.unwrap();

    assert_eq!(principal.id, "external");
}

#[tokio::test]
#[serial]
async fn invalid_token_is_rejected() {
    let authenticator = AvaInstanceAuthenticator::new(vec![TOKEN.to_string()]);
    let context = bearer_context("wrong-token", Some("inst-beta"));

    let err = authenticator.authenticate(&context).await.unwrap_err();

    assert!(err.to_string().contains("invalid bearer token"), "{err}");
}

#[tokio::test]
#[serial]
async fn non_bearer_scheme_is_rejected() {
    let authenticator = AvaInstanceAuthenticator::new(vec![TOKEN.to_string()]);
    let context = AuthContext::new("apikey".to_string(), TOKEN.to_string());

    let err = authenticator.authenticate(&context).await.unwrap_err();

    assert!(err.to_string().contains("expected 'bearer'"), "{err}");
}

#[tokio::test]
#[serial]
async fn authenticator_scheme_matches_card_declaration() {
    let authenticator = AvaInstanceAuthenticator::new(vec![TOKEN.to_string()]);
    let scheme = authenticator.security_scheme();

    let json = serde_json::to_value(scheme).unwrap();
    // 官方 AgentCard 规范：http 型 scheme 载荷里声明 bearer。
    let inner = json
        .get("httpAuthSecurityScheme")
        .ok_or_else(|| panic!("expected http security scheme payload, got {json}"))
        .unwrap();
    assert_eq!(inner.get("scheme").and_then(|v| v.as_str()), Some("bearer"));
}

#[tokio::test]
#[serial]
async fn extractor_ignores_non_bearer_authorization() {
    let extractor = AvaA2aExtractor;
    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::AUTHORIZATION,
        HeaderValue::from_str("Basic dXNlcjpwd2Q=").unwrap(),
    );

    assert!(extractor.extract_from_headers(&headers).await.is_none());
}

/// principal 构造语义（与 a2a-rs AuthPrincipal 契约对齐）。
#[test]
#[serial]
fn auth_principal_carries_scheme_and_id() {
    let principal = AuthPrincipal::new("inst-alpha".to_string(), "bearer".to_string());
    assert_eq!(principal.id, "inst-alpha");
    assert_eq!(principal.scheme, "bearer");
}
