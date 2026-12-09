//! `error` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn payload_too_large_detection() {
    // DashScope 16MB 网关限制（400 + 错误体明示 body 超限）。
    let err = parse_json_error(
        400,
        r#"{"error":{"message":"Exceeded limit on max bytes to request body : 16777216"}}"#,
    );
    assert!(err.is_payload_too_large());

    // 413 直接识别。
    let err = parse_json_error(413, r#"{"error":{"message":"any"}}"#);
    assert!(err.is_payload_too_large());

    // 其余 400 语义错误不误判。
    let err = parse_json_error(400, r#"{"error":{"message":"invalid model name"}}"#);
    assert!(!err.is_payload_too_large());

    // 非 4xx Provider 错误不识别。
    let err = parse_json_error(500, r#"{"error":{"message":"boom"}}"#);
    assert!(!err.is_payload_too_large());
}
