//! `vendors` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn deepseek_preset_exists() {
    let preset = vendor_by_name("deepseek").unwrap();
    assert_eq!(preset.title, "DeepSeek");
    assert!(preset.base_url.contains("deepseek"));
}

#[test]
fn ollama_url_normalized() {
    assert_eq!(
        build_ollama_client("http://localhost:11434").chat_url_private_for_test(),
        "http://localhost:11434/v1/chat/completions"
    );
    assert_eq!(
        build_ollama_client("http://localhost:11434/v1").chat_url_private_for_test(),
        "http://localhost:11434/v1/chat/completions"
    );
}
