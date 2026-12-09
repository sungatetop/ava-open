//! `stt` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::json;
use serial_test::serial;
use std::fs;

fn tmp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_stt_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
#[serial]
fn defaults_match_design() {
    let s = SttSettingsFile::default();
    assert!(!s.enabled);
    assert_eq!(s.mode, SttMode::Provider);
    assert_eq!(s.capability, SttCapability::Transcribe);
    assert_eq!(
        s.local,
        SttLocalConfig {
            model_id: "sensevoice-small".into(),
            language: "auto".into()
        }
    );
    assert_eq!(s.provider.protocol, SttProtocol::Auto);
    assert_eq!(s.provider.model, "qwen3-asr-flash");
    assert_eq!(s.realtime.protocol, SttRealtimeProtocol::Auto);
    assert_eq!(s.realtime.model, "qwen3-asr-flash-realtime");
}

#[test]
#[serial]
fn update_and_persist() {
    let root = tmp("persist");
    {
        let s = SttSettings::new(&root, crate::seat::SeatSlot::new());
        let updated = s
            .update(&json!({ "enabled": true, "mode": "local" }))
            .unwrap();
        assert!(updated.enabled);
        assert_eq!(updated.mode, SttMode::Local);
        // 未 patch 的键保持默认。
        assert_eq!(updated.local.model_id, "sensevoice-small");
    }
    let s2 = SttSettings::new(&root, crate::seat::SeatSlot::new());
    let loaded = s2.get();
    assert!(loaded.enabled);
    assert_eq!(loaded.mode, SttMode::Local);
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn patch_validation() {
    let root = tmp("validate");
    let s = SttSettings::new(&root, crate::seat::SeatSlot::new());
    // 非法枚举。
    assert!(s.update(&json!({ "mode": "bogus" })).is_err());
    assert!(s.update(&json!({ "capability": 1 })).is_err());
    assert!(s
        .update(&json!({ "provider": { "protocol": "ws" } }))
        .is_err());
    assert!(s
        .update(&json!({ "realtime": { "protocol": "ws" } }))
        .is_err());
    // 合法 patch。
    assert!(s
        .update(&json!({ "realtime": { "protocol": "dash_inference" } }))
        .is_ok());
    // model_id 不在目录。
    assert!(s
        .update(&json!({ "local": { "model_id": "gpt-4" } }))
        .is_err());
    // 未知设置键被忽略（旧文件的 download_base_url 等历史字段不再受支持）。
    assert!(s
        .update(&json!({ "local": { "model_id": "sensevoice-small" } }))
        .is_ok());
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn patch_only_overwrites_existing_keys() {
    let root = tmp("merge");
    let s = SttSettings::new(&root, crate::seat::SeatSlot::new());
    s.update(&json!({ "local": { "language": "zh" } })).unwrap();
    let v = s.get();
    // merge 仅覆盖出现的键：model_id 保持默认。
    assert_eq!(
        v.local,
        SttLocalConfig {
            model_id: "sensevoice-small".into(),
            language: "zh".into()
        }
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn protocol_auto_mapping() {
    assert_eq!(
        SttProtocol::Auto.resolve("dashscope"),
        SttProtocol::DashChat
    );
    assert_eq!(
        SttProtocol::Auto.resolve("DashScope"),
        SttProtocol::DashChat
    );
    assert_eq!(
        SttProtocol::Auto.resolve("openai"),
        SttProtocol::Transcriptions
    );
    assert_eq!(
        SttProtocol::DashChat.resolve("openai"),
        SttProtocol::DashChat
    );
    // 实时通道：dashscope → 原生 inference，其余 → OpenAI 风格 realtime。
    assert_eq!(
        SttRealtimeProtocol::Auto.resolve("dashscope"),
        SttRealtimeProtocol::DashInference
    );
    assert_eq!(
        SttRealtimeProtocol::Auto.resolve("DashScope"),
        SttRealtimeProtocol::DashInference
    );
    assert_eq!(
        SttRealtimeProtocol::Auto.resolve("openai"),
        SttRealtimeProtocol::OpenaiRealtime
    );
    assert_eq!(
        SttRealtimeProtocol::DashInference.resolve("openai"),
        SttRealtimeProtocol::DashInference
    );
}

#[test]
#[serial]
fn non_empty_filters_auto_and_blank() {
    assert_eq!(non_empty(Some("zh")), Some("zh".into()));
    assert_eq!(non_empty(Some("auto")), None);
    assert_eq!(non_empty(Some("AUTO")), None);
    assert_eq!(non_empty(Some(" ")), None);
    assert_eq!(non_empty(None), None);
}

// ---------------------------------------------------------------------------
// SttService：warm 本地实例缓存（P4）
// ---------------------------------------------------------------------------

/// 构造独立临时目录的 SttService（返回根目录供清理）。
fn service(name: &str) -> (SttService, std::path::PathBuf) {
    let root = tmp(name);
    let secrets = std::sync::Arc::new(std::sync::Mutex::new(SecretStore::new(&root).unwrap()));
    let providers = std::sync::Arc::new(std::sync::Mutex::new(ProviderStore::load(&root)));
    let svc = SttService::new(&root, crate::seat::SeatSlot::new(), secrets, providers).unwrap();
    (svc, root)
}

#[test]
#[serial]
fn warm_local_caches_until_invalidated() {
    let (svc, root) = service("warm_rebuild");
    assert!(svc.warm_local.lock().unwrap().is_none());
    // 首次取用：新建并缓存。
    let first = svc.local_transcriber("sensevoice-small").unwrap();
    assert_eq!(
        svc.warm_local.lock().unwrap().as_ref().unwrap().model_id,
        "sensevoice-small"
    );
    // 同 id 再次取用：缓存命中（同一实例）。
    let again = svc.local_transcriber("sensevoice-small").unwrap();
    assert_eq!(format!("{first:?}"), format!("{again:?}"));
    // 失效后缓存清空，下次取用重建。
    svc.invalidate_warm_local("sensevoice-small");
    assert!(svc.warm_local.lock().unwrap().is_none());
    svc.local_transcriber("sensevoice-small").unwrap();
    assert!(svc.warm_local.lock().unwrap().is_some());
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn invalidate_warm_local_clears_matching_id_only() {
    let (svc, root) = service("warm_invalidate");
    svc.local_transcriber("sensevoice-small").unwrap();
    // id 不匹配：保持不动。
    svc.invalidate_warm_local("no-such-model");
    assert_eq!(
        svc.warm_local.lock().unwrap().as_ref().unwrap().model_id,
        "sensevoice-small"
    );
    // id 匹配：清空。
    svc.invalidate_warm_local("sensevoice-small");
    assert!(svc.warm_local.lock().unwrap().is_none());
    // 空缓存失效：空操作不 panic。
    svc.invalidate_warm_local("sensevoice-small");
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn local_transcriber_sensevoice_and_unknown_id() {
    let (svc, root) = service("dispatch_kind");
    // SenseVoice 条目 → SenseVoice 适配器（new 不加载模型，可离线构造）。
    let sensevoice = svc.local_transcriber("sensevoice-small").unwrap();
    assert!(matches!(sensevoice, AnyLocalTranscriber::SenseVoice(_)));
    // 未知 id：UnknownModel。
    assert!(matches!(
        svc.local_transcriber("no-such-model").unwrap_err(),
        SttError::UnknownModel(_)
    ));
    let _ = fs::remove_dir_all(&root);
}
