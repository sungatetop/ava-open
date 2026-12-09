//! `discovery` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use serde_json::json;

use super::{classify_status, parse_models_body, DiscoveryError};

#[test]
fn classify_status_401_403_maps_to_auth_failed() {
    assert_eq!(classify_status(401), DiscoveryError::AuthFailed);
    assert_eq!(classify_status(403), DiscoveryError::AuthFailed);
}

#[test]
fn classify_status_5xx_maps_to_unreachable() {
    assert!(matches!(
        classify_status(502),
        DiscoveryError::Unreachable(_)
    ));
    assert!(matches!(
        classify_status(503),
        DiscoveryError::Unreachable(_)
    ));
}

#[test]
fn classify_status_404_and_other_maps_to_protocol_mismatch() {
    assert!(matches!(
        classify_status(404),
        DiscoveryError::ProtocolMismatch(_)
    ));
    assert!(matches!(
        classify_status(400),
        DiscoveryError::ProtocolMismatch(_)
    ));
}

#[test]
fn parse_models_body_reads_data_array() {
    let body = json!({
        "data": [
            {"id": "gpt-x", "object": "model"},
            {"id": "embed-y", "object": "model"},
        ]
    });
    let models = parse_models_body(&body).expect("ok");
    assert_eq!(
        models.iter().map(|(id, _, _)| id.as_str()).collect::<Vec<_>>(),
        vec!["gpt-x", "embed-y"]
    );
}

#[test]
fn parse_models_body_skips_malformed_entries() {
    let body = json!({
        "data": [
            {"id": "good"},
            {"object": "model"},            // 缺 id → 跳过
            {"id": 42},                     // id 非字符串 → 跳过
            {"id": "also-good"},
        ]
    });
    let models = parse_models_body(&body).expect("ok");
    assert_eq!(
        models.iter().map(|(id, _, _)| id.as_str()).collect::<Vec<_>>(),
        vec!["good", "also-good"]
    );
}

#[test]
fn parse_models_body_empty_data_is_ok() {
    let body = json!({"data": []});
    let models = parse_models_body(&body).expect("ok");
    assert!(models.is_empty());
}

#[test]
fn parse_models_body_missing_data_is_protocol_mismatch() {
    assert_eq!(
        parse_models_body(&json!({"models": []})),
        Err(DiscoveryError::ProtocolMismatch("缺少 data 数组字段".into()))
    );
    assert!(matches!(
        parse_models_body(&json!("not-an-object")),
        Err(DiscoveryError::ProtocolMismatch(_))
    ));
}
