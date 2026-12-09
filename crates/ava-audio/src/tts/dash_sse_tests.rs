//! `dash_sse` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::json;

use crate::tts::dash_sse::{DashSseCloudTts, SseAudioCollector};
use crate::tts::{TtsEngine, TtsError};

fn audio_event(payload: &[u8]) -> String {
    format!("data: {}\n", json!({ "output": { "audio": { "data": STANDARD.encode(payload) } } }))
}

#[test]
fn collector_concatenates_audio_chunks_in_order() {
    let mut collector = SseAudioCollector::default();
    collector.feed_line(&audio_event(b"RIFF0000")).expect("chunk 1");
    collector.feed_line("event: result").expect("event line ignored");
    collector.feed_line("").expect("empty line ignored");
    collector.feed_line(&audio_event(b"WAVEdata")).expect("chunk 2");
    assert_eq!(collector.finish().expect("finish"), b"RIFF0000WAVEdata".to_vec());
}

#[test]
fn collector_failed_event_maps_to_upstream_error() {
    let mut collector = SseAudioCollector::default();
    let line = format!(
        "data: {}",
        json!({ "output": { "task_status": "FAILED" }, "message": "quota exceeded" })
    );
    let err = collector.feed_line(&line).expect_err("failed event must error");
    assert!(matches!(err, TtsError::Upstream(msg) if msg.contains("quota exceeded")));
}

#[test]
fn collector_succeeded_finish_event_is_not_audio() {
    let mut collector = SseAudioCollector::default();
    collector
        .feed_line(r#"data: {"output": {"task_status": "SUCCEEDED"}, "usage": {}}"#)
        .expect("finish event without audio is tolerated");
    let err = collector.finish().expect_err("no audio must fail");
    assert!(matches!(err, TtsError::Upstream(msg) if msg.contains("no audio data")));
}

#[test]
fn collector_rejects_malformed_json() {
    let mut collector = SseAudioCollector::default();
    let err = collector.feed_line("data: {broken").expect_err("malformed json must fail");
    assert!(matches!(err, TtsError::Upstream(msg) if msg.contains("sse parse failed")));
}

#[test]
fn new_appends_endpoint_path_and_tolerates_trailing_slash() {
    let tts = DashSseCloudTts::new("https://dashscope.aliyuncs.com/", "key", "cosyvoice-v3-flash")
        .expect("construct");
    assert_eq!(
        tts.endpoint,
        "https://dashscope.aliyuncs.com/api/v1/services/audio/tts/SpeechSynthesizer"
    );
}

#[tokio::test]
async fn synthesize_rejects_empty_text() {
    let tts = DashSseCloudTts::new("https://dashscope.aliyuncs.com", "key", "cosyvoice-v3-flash")
        .expect("construct");
    let err = tts
        .synthesize("   ", &Default::default())
        .await
        .expect_err("empty text must fail");
    assert!(matches!(err, TtsError::InvalidInput(_)));
}

#[tokio::test]
#[ignore = "requires DASHSCOPE_API_KEY + network access"]
async fn dashscope_sse_live_smoke() {
    let key = std::env::var("DASHSCOPE_API_KEY").unwrap_or_default();
    assert!(!key.is_empty(), "set DASHSCOPE_API_KEY to run the live smoke");
    let tts = DashSseCloudTts::new("https://dashscope.aliyuncs.com", key, "cosyvoice-v3-flash")
        .expect("construct");
    let audio = tts
        .synthesize("今天天气真不错，我们去公园散步吧。", &Default::default())
        .await
        .expect("live synthesize");
    assert_eq!(&audio.wav_bytes[0..4], b"RIFF", "output must be a valid WAV");
    assert_eq!(audio.sample_rate, 24000);
}
