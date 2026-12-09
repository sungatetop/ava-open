//! `sense_voice` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 真实 SenseVoice 推理放 P6 冒烟（模型文件不进 CI）；此处覆盖语言映射、
//! 段拼接、目录/文件缺失与静音拒绝等纯逻辑分支。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{join_segments, map_language, LocalSenseVoice};
use crate::stt::audio;
use crate::stt::{ModelDir, SttError, TranscribeAudio, TranscribeOptions};

fn tmp_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("ava_audio_sensevoice_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn sensevoice(dir: &Path) -> LocalSenseVoice {
    LocalSenseVoice::new(ModelDir(dir.to_path_buf()), "sensevoice-small").expect("new sensevoice")
}

fn one_second_sine_wav() -> TranscribeAudio {
    let len = audio::SAMPLE_RATE as usize;
    let samples: Vec<i16> = (0..len)
        .map(|i| {
            let value = (i as f32 / audio::SAMPLE_RATE as f32 * 220.0
                * std::f32::consts::TAU)
                .sin()
                * i16::MAX as f32
                * 0.5;
            value as i16
        })
        .collect();
    TranscribeAudio {
        wav_bytes: audio::encode_wav_pcm16(&samples, audio::SAMPLE_RATE),
    }
}

#[test]
fn map_language_normalizes_and_falls_back_to_auto() {
    assert_eq!(map_language(None), "auto");
    assert_eq!(map_language(Some("zh")), "zh");
    assert_eq!(map_language(Some("zh-CN")), "zh");
    assert_eq!(map_language(Some("en-US")), "en");
    assert_eq!(map_language(Some("yue")), "yue");
    assert_eq!(map_language(Some("ja-JP")), "ja");
    assert_eq!(map_language(Some("ko")), "ko");
    // 不支持的语言 / auto / 大小写归一后回退 auto。
    assert_eq!(map_language(Some("fr-FR")), "auto");
    assert_eq!(map_language(Some("auto")), "auto");
    assert_eq!(map_language(Some("AUTO")), "auto");
    assert_eq!(map_language(Some("")), "auto");
}

#[test]
fn join_segments_by_language() {
    // CJK 语言段间不加空格。
    assert_eq!(join_segments(&["你好".into(), "世界".into()], "zh"), "你好世界");
    assert_eq!(join_segments(&["こんにちは".into(), "世界".into()], "ja"), "こんにちは世界");
    assert_eq!(join_segments(&["안녕".into(), "하세요".into()], "ko"), "안녕하세요");
    assert_eq!(join_segments(&["你好".into(), "呀".into()], "yue"), "你好呀");
    // 其余语言（含 auto）空格连接。
    assert_eq!(join_segments(&["hello".into(), "world".into()], "en"), "hello world");
    assert_eq!(join_segments(&["hello".into(), "world".into()], "auto"), "hello world");
    assert_eq!(join_segments(&[], "zh"), "");
}

#[test]
fn new_rejects_unknown_ids() {
    let dir = tmp_dir("kind");
    // 目录内非 SenseVoice 条目与未知 id 均拒绝（当前目录仅 sensevoice-small）。
    let rejected = LocalSenseVoice::new(ModelDir(dir.clone()), "no-such-model");
    assert!(matches!(rejected, Err(SttError::UnknownModel(_))), "got {rejected:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn transcribe_rejects_audio_shorter_than_quarter_second() {
    let dir = tmp_dir("short");
    let sensevoice = sensevoice(&dir);
    let short = audio::encode_wav_pcm16(&[0_i16; 100], audio::SAMPLE_RATE);
    let result = sensevoice.transcribe_blocking(
        &TranscribeAudio { wav_bytes: short },
        &TranscribeOptions::default(),
    );
    assert!(matches!(result, Err(SttError::InvalidAudio(_))), "got {result:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn transcribe_rejects_invalid_wav_before_touching_model() {
    let dir = tmp_dir("bad");
    let sensevoice = sensevoice(&dir);
    let result = sensevoice.transcribe_blocking(
        &TranscribeAudio { wav_bytes: b"junk".to_vec() },
        &TranscribeOptions::default(),
    );
    assert!(matches!(result, Err(SttError::InvalidAudio(_))), "got {result:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn transcribe_requires_installed_model_files() {
    let dir = tmp_dir("missing");
    let sensevoice = sensevoice(&dir);
    let result =
        sensevoice.transcribe_blocking(&one_second_sine_wav(), &TranscribeOptions::default());
    assert!(matches!(result, Err(SttError::ModelNotReady(_))), "got {result:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn clone_shares_warm_cache() {
    let dir = tmp_dir("clone");
    let sensevoice = sensevoice(&dir);
    let cloned = sensevoice.clone();
    assert!(Arc::ptr_eq(&sensevoice.session, &cloned.session));
    cloned.invalidate();
    // 经 clone 失效后，原实例的缓存同样为空（共享同一份缓存）。
    assert!(
        sensevoice.session.cached().is_none(),
        "clone must share the warm cache"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
