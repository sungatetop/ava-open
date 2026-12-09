//! `client` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn submit_rejection_includes_node_error_details() {
    let body = r#"{"error": {"type": "invalid_prompt"}, "node_errors": {"9": {"class_type": "CheckpointLoaderSimple", "errors": [{"message": "Value not in list", "details": "no_such.safetensors"}]}}}"#;
    match ComfyClient::status_error(400, body, "http://127.0.0.1:8188/prompt") {
        ComfyError::SubmitRejected { details } => {
            assert!(details.contains("9"));
            assert!(details.contains("Value not in list"));
            assert!(details.contains("no_such.safetensors"));
        }
        other => panic!("expected SubmitRejected, got {other}"),
    }
}

#[test]
fn unauthorized_maps_401_with_token_guidance() {
    let url = "http://127.0.0.1:8188/prompt";
    let error = ComfyClient::status_error(401, "denied", url);
    let ComfyError::Unauthorized { url: actual } = error else {
        panic!("expected Unauthorized, got {error:?}");
    };
    assert_eq!(actual, url);
    let text = ComfyError::Unauthorized { url: actual }.to_string();
    assert!(text.contains("HTTP 401"), "{text}");
    assert!(text.contains("API Token"), "{text}");
}

#[test]
fn non_400_maps_to_server_error_with_truncated_body() {
    let body = "x".repeat(500);
    match ComfyClient::status_error(500, &body, "http://127.0.0.1:8188/prompt") {
        ComfyError::Server { status, body } => {
            assert_eq!(status, 500);
            assert!(body.ends_with("..."));
            assert!(body.len() < 500);
        }
        other => panic!("expected Server, got {other}"),
    }
}
