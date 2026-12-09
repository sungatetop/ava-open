//! `tts_service` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use serial_test::serial;
use std::path::PathBuf;

use super::*;
use ava_audio::tts::TtsError;

/// 独立临时目录（按用例名隔离，结束清理）。
fn tmp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_tts_service_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 预置启用 TTS 的设置与 DashScope 密钥的服务。
fn service(tag: &str) -> (TtsService, PathBuf) {
    let dir = tmp(tag);
    std::fs::write(
        dir.join("app-settings.json"),
        json!({"tts": {"enabled": true, "model": "cosyvoice-v3-flash", "voice": "longanyang", "speed": 1.0}})
            .to_string(),
    )
    .unwrap();
    let settings = AppSettings::new(&dir, crate::seat::SeatSlot::new());
    let secrets = Arc::new(Mutex::new(SecretStore::new(&dir).unwrap()));
    secrets
        .lock()
        .unwrap()
        .set_in(
            &UserPartition::public(&dir),
            "provider:dashscope",
            "sk-test",
        )
        .unwrap();
    (TtsService::new(settings, secrets), dir)
}

#[test]
#[serial]
fn disabled_by_default() {
    let dir = tmp("disabled");
    let settings = AppSettings::new(&dir, crate::seat::SeatSlot::new());
    let secrets = Arc::new(Mutex::new(SecretStore::new(&dir).unwrap()));
    let service = TtsService::new(settings, secrets);
    assert!(!service.enabled_in(&UserPartition::public(&dir)));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[serial]
fn cache_key_separates_all_output_factors() {
    let base = cache_key("你好", "longanyang", 1.0, "cosyvoice-v3-flash");
    assert_eq!(
        base,
        cache_key("你好", "longanyang", 1.0, "cosyvoice-v3-flash"),
        "同键稳定（缓存命中前提）"
    );
    assert_ne!(
        base,
        cache_key("再见", "longanyang", 1.0, "cosyvoice-v3-flash")
    );
    assert_ne!(
        base,
        cache_key("你好", "longxiaochun", 1.0, "cosyvoice-v3-flash")
    );
    assert_ne!(
        base,
        cache_key("你好", "longanyang", 1.5, "cosyvoice-v3-flash")
    );
    assert_ne!(base, cache_key("你好", "longanyang", 1.0, "cosyvoice-v2"));
}

#[test]
#[serial]
fn settings_fields_fall_back_on_blank_or_out_of_range() {
    assert_eq!(string_field(&json!({"model": "m1"}), "model", "dflt"), "m1");
    assert_eq!(
        string_field(&json!({"model": "   "}), "model", "dflt"),
        "dflt"
    );
    assert_eq!(string_field(&json!({}), "model", "dflt"), "dflt");
    assert_eq!(string_field(&json!({"model": 3}), "model", "dflt"), "dflt");
    assert_eq!(f32_from(&json!({"speed": 1.5}), "speed"), 1.5);
    assert_eq!(
        f32_from(&json!({"speed": 3.0}), "speed"),
        1.0,
        "越界回退 1.0"
    );
    assert_eq!(f32_from(&json!({}), "speed"), 1.0);
}

#[tokio::test]
async fn speak_to_file_reuses_cached_product() {
    let (service, root) = service("cached");
    // 预写命中产物（与设置键完全一致：voice=longanyang / speed=1.0 / model=cosyvoice-v3-flash）。
    let wav = ava_audio::tts::wav::encode_pcm16(&[100i16; 2400], 24000, 1);
    let path = root.join("audio").join("tts").join(format!(
        "{}.wav",
        cache_key("你好", "longanyang", 1.0, "cosyvoice-v3-flash")
    ));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &wav).unwrap();

    let value = service
        .speak_to_file_in(&UserPartition::public(&root), "你好", None)
        .await
        .unwrap();
    assert_eq!(value["cached"], true, "命中缓存不发起合成");
    assert_eq!(value["path"], path.display().to_string());
    assert_eq!(value["sample_rate"], 24000);
    assert_eq!(value["bytes"], wav.len());
    assert_eq!(value["duration_sec"], 0.1, "4800B / (24000×2B/s)");
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn speak_to_file_requires_dashscope_key_on_cache_miss() {
    let (service, root) = service("no_key");
    service
        .secrets
        .lock()
        .unwrap()
        .remove_in(&UserPartition::public(&root), "provider:dashscope")
        .unwrap();
    let err = service
        .speak_to_file_in(&UserPartition::public(&root), "你好", None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, TtsError::Auth(_)),
        "缓存未命中且无密钥 → Auth（不触发网络请求）"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn explicit_voice_overrides_settings_for_cache_key() {
    let (service, root) = service("voice_override");
    let wav = ava_audio::tts::wav::encode_pcm16(&[50i16; 1200], 24000, 1);
    let path = root.join("audio").join("tts").join(format!(
        "{}.wav",
        cache_key("hi", "longxiaochun", 1.0, "cosyvoice-v3-flash")
    ));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &wav).unwrap();

    let value = service
        .speak_to_file_in(&UserPartition::public(&root), "hi", Some("longxiaochun"))
        .await
        .unwrap();
    assert_eq!(value["cached"], true, "显式音色进入缓存键");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
#[serial]
fn read_audio_allows_cache_files_only() {
    let (service, dir) = service("read_audio");
    let partition = UserPartition::public(&dir);
    let root = dir.join("audio").join("tts");
    std::fs::create_dir_all(&root).unwrap();
    let product = root.join("abc.wav");
    std::fs::write(&product, b"RIFF----WAVE").unwrap();
    assert_eq!(
        service
            .read_audio_in(&partition, &product.display().to_string())
            .as_deref(),
        Some(&b"RIFF----WAVE"[..]),
        "缓存目录内产物可读"
    );
    // 越界：数据目录下但不在 tts 缓存内。
    let outside = dir.join("other.wav");
    std::fs::write(&outside, b"x").unwrap();
    assert_eq!(
        service.read_audio_in(&partition, &outside.display().to_string()),
        None
    );
    // 越界：`..` 逃逸到缓存目录外。
    let escape = format!("{}/../../secrets.json", root.display());
    assert_eq!(
        service.read_audio_in(&partition, &escape),
        None,
        "路径逃逸被拒"
    );
    // 不存在与目录本身均拒绝。
    assert_eq!(
        service.read_audio_in(&partition, &root.join("missing.wav").display().to_string()),
        None
    );
    assert_eq!(
        service.read_audio_in(&partition, &root.display().to_string()),
        None,
        "目录非文件"
    );
    assert_eq!(service.read_audio_in(&partition, ""), None);
    let _ = std::fs::remove_dir_all(dir);
}

/// 产物按分区隔离：p1 的 WAV 对 p2 不可读（不涉及真实网络）。
#[test]
#[serial]
fn read_audio_in_is_partition_scoped() {
    let (service, dir) = service("read_audio_partition");
    let p1 = UserPartition::for_user(&dir, "11111111-1111-4111-8111-111111111111").unwrap();
    let p2 = UserPartition::for_user(&dir, "22222222-2222-4222-8222-222222222222").unwrap();
    let root = p1.tts_audio();
    std::fs::create_dir_all(&root).unwrap();
    let product = root.join("p1.wav");
    std::fs::write(&product, b"RIFF----WAVE").unwrap();
    let path = product.display().to_string();
    assert_eq!(
        service.read_audio_in(&p1, &path).as_deref(),
        Some(&b"RIFF----WAVE"[..]),
        "本分区产物可读"
    );
    assert_eq!(service.read_audio_in(&p2, &path), None, "跨分区不可读");
    let _ = std::fs::remove_dir_all(dir);
}
