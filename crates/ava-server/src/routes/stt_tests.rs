//! `stt` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn error_status_mapping() {
    let (code, _) = stt_error_response(SttError::InvalidAudio("bad".into()));
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let (code, _) = stt_error_response(SttError::ModelNotReady("m".into()));
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let (code, _) = stt_error_response(SttError::Auth("no key".into()));
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let (code, _) = stt_error_response(SttError::UnknownModel("x".into()));
    assert_eq!(code, StatusCode::NOT_FOUND);
    let (code, _) = stt_error_response(SttError::AlreadyDownloading("x".into()));
    assert_eq!(code, StatusCode::CONFLICT);
    let (code, _) = stt_error_response(SttError::Network("down".into()));
    assert_eq!(code, StatusCode::BAD_GATEWAY);
    let (code, _) = stt_error_response(SttError::Upstream("bad body".into()));
    assert_eq!(code, StatusCode::BAD_GATEWAY);
}

#[test]
fn status_json_shapes() {
    assert_eq!(
        status_json(&ModelStatus::NotInstalled),
        json!({ "state": "not_installed" })
    );
    assert_eq!(
        status_json(&ModelStatus::Downloading {
            downloaded_bytes: 10,
            total_bytes: 100
        }),
        json!({ "state": "downloading", "downloaded_bytes": 10, "total_bytes": 100 })
    );
    assert_eq!(
        status_json(&ModelStatus::Installed { verified: true }),
        json!({ "state": "installed", "verified": true })
    );
}
