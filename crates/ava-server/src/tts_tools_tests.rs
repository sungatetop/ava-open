//! `tts_tools` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::app_settings::AppSettings;
use crate::secrets::SecretStore;
use crate::tts_service::cache_key;
use ava_harness::tool::ToolPartial;
use serial_test::serial;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// 空进度回调（owned Arc 形态，对齐 `ToolProgressFn`）。
fn noop_update() -> ToolProgressFn {
    Arc::new(|_: ToolPartial| {})
}

/// 独立临时目录。
fn tmp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_tts_tools_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 预置 `tts.enabled` 的服务（enabled=false 时不写设置文件即缺省关）。
fn service(tag: &str, enabled: bool) -> (Arc<TtsService>, PathBuf) {
    let dir = tmp(tag);
    if enabled {
        std::fs::write(
            dir.join("app-settings.json"),
            json!({"tts": {"enabled": true}}).to_string(),
        )
        .unwrap();
    }
    let settings = AppSettings::new(&dir, crate::seat::SeatSlot::new());
    let secrets = Arc::new(Mutex::new(SecretStore::new(&dir).unwrap()));
    (Arc::new(TtsService::new(settings, secrets)), dir)
}

fn call(arguments: serde_json::Value) -> ToolCall {
    ToolCall {
        id: "t1".into(),
        name: "speak".into(),
        arguments,
    }
}

/// 公共根分区（测试数据根即分区根）。
fn public(root: &Path) -> UserPartition {
    UserPartition::public(root)
}

#[test]
#[serial]
fn definition_declares_required_text() {
    let (service, root) = service("def", true);
    let tools = speak_tools(&service, public(&root));
    assert_eq!(tools.len(), 1);
    let def = tools[0].definition();
    assert_eq!(def.name, "speak");
    assert_eq!(def.input_schema["required"][0], "text");
    assert_eq!(def.input_schema["properties"]["text"]["type"], "string");
    assert_eq!(def.input_schema["properties"]["voice"]["type"], "string");
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn missing_text_fails() {
    let (service, root) = service("no_text", true);
    let tool = &speak_tools(&service, public(&root))[0];
    let err = tool
        .execute(&call(json!({})), &CancellationToken::new(), noop_update())
        .await
        .unwrap_err();
    assert!(err.message.contains("text is required"));
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn disabled_service_fails() {
    let (service, root) = service("disabled", false);
    let tool = &speak_tools(&service, public(&root))[0];
    let err = tool
        .execute(
            &call(json!({"text": "你好"})),
            &CancellationToken::new(),
            noop_update(),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("未启用"));
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn cached_product_returns_metadata() {
    let (service, root) = service("cached", true);
    // 预写命中产物（缺省键：voice=longanyang / speed=1.0 / model=cosyvoice-v3-flash），
    // 工具路径不触网即可验证结果归一。
    let wav = ava_audio::tts::wav::encode_pcm16(&[100i16; 2400], 24000, 1);
    let file = root.join("audio").join("tts").join(format!(
        "{}.wav",
        cache_key("你好", "longanyang", 1.0, "cosyvoice-v3-flash")
    ));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, &wav).unwrap();

    let tool = &speak_tools(&service, public(&root))[0];
    let result = tool
        .execute(
            &call(json!({"text": "你好"})),
            &CancellationToken::new(),
            noop_update(),
        )
        .await
        .unwrap();
    assert_eq!(result.details["cached"], true);
    assert_eq!(result.details["path"], file.display().to_string());
    assert_eq!(result.details["duration_sec"], 0.1);
    assert!(
        matches!(&result.content[0], ContentBlock::Text { text } if text.contains("cached")),
        "模型面文本承载同一 JSON"
    );
    let _ = std::fs::remove_dir_all(root);
}
