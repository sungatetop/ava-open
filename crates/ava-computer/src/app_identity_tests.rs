//! `app_identity` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn normalize_lowercases_and_unifies_separators() {
    // ADR-003 D2：小写 + `\` → `/` + 去首尾空白。
    assert_eq!(
        normalize_app_key(r"  C:\Windows\System32\Notepad.EXE "),
        "c:/windows/system32/notepad.exe"
    );
    assert_eq!(
        normalize_app_key("c:/Windows/System32/notepad.exe"),
        normalize_app_key(r"C:\windows\system32\NOTEPAD.exe")
    );
}

#[test]
fn normalize_keeps_distinct_directories_distinct() {
    // 同名 exe 位于不同目录时必须得到不同键（否决 `app_id` 作键的原因）。
    assert_ne!(
        normalize_app_key(r"C:\Tools\app.exe"),
        normalize_app_key(r"C:\Other\app.exe")
    );
}

#[test]
fn denied_message_names_the_app_and_points_to_settings() {
    let msg = denied_message("c:/apps/foo.exe");
    assert!(msg.starts_with("APP_CONSENT_DENIED:"), "msg: {msg}");
    assert!(msg.contains("c:/apps/foo.exe"), "msg: {msg}");
    assert!(msg.contains("Settings > Computer Use"), "msg: {msg}");
}
