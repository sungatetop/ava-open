//! `channels_dingtalk_register` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn phase_display_mapping() {
    assert_eq!(Phase::Idle.as_str(), "idle");
    assert_eq!(Phase::QrReady.as_str(), "qr_ready");
    assert_eq!(Phase::Connected.as_str(), "connected");
    assert_eq!(Phase::Denied.as_str(), "denied");
    assert_eq!(Phase::Expired.as_str(), "expired");
}

#[test]
fn session_state_defaults_to_idle() {
    let st = SessionState::default();
    assert_eq!(st.phase, Phase::Idle);
    assert_eq!(st.app_id, None);
    assert_eq!(st.error, None);
}
