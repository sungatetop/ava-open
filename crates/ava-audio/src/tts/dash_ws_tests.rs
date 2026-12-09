//! `dash_ws` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use serde_json::json;

use crate::tts::dash_ws::{
    DashWsCloudTts, TtsStreamEvent, tts_continue_task_frame, tts_finish_task_frame,
    tts_run_task_frame,
};
use crate::tts::{SynthOptions, TtsError};

#[test]
fn new_appends_inference_path_via_ws_base_normalization() {
    // compatible-mode base → api-ws 网关 + /inference/；尾斜杠容忍。
    let tts = DashWsCloudTts::new(
        "https://dashscope.aliyuncs.com/compatible-mode/v1/",
        "key",
        "cosyvoice-v3-flash",
    )
    .expect("construct");
    assert_eq!(tts.endpoint, "wss://dashscope.aliyuncs.com/api-ws/v1/inference/");
}

#[test]
fn new_rejects_empty_base_url_and_model() {
    let err = DashWsCloudTts::new("  ", "key", "cosyvoice-v3-flash").expect_err("empty base_url");
    assert!(matches!(err, TtsError::Network(msg) if msg.contains("base_url is empty")));
    let err = DashWsCloudTts::new("https://dashscope.aliyuncs.com", "key", "  ")
        .expect_err("empty model");
    assert!(matches!(err, TtsError::InvalidInput(msg) if msg.contains("model name is empty")));
}

#[test]
fn run_task_frame_carries_tts_task_group_and_parameters() {
    let frame = tts_run_task_frame(
        "task-1",
        "cosyvoice-v3-flash",
        &SynthOptions { voice: "longanyang".into(), speed: 1.25 },
    );
    assert_eq!(frame["header"]["action"], "run-task");
    assert_eq!(frame["header"]["task_id"], "task-1");
    assert_eq!(frame["header"]["streaming"], "duplex");
    assert_eq!(frame["payload"]["task_group"], "audio");
    assert_eq!(frame["payload"]["task"], "tts");
    assert_eq!(frame["payload"]["function"], "SpeechSynthesizer");
    assert_eq!(frame["payload"]["model"], "cosyvoice-v3-flash");
    assert_eq!(frame["payload"]["parameters"]["voice"], "longanyang");
    assert_eq!(frame["payload"]["parameters"]["format"], "pcm");
    assert_eq!(frame["payload"]["parameters"]["sample_rate"], 24000);
    assert_eq!(frame["payload"]["parameters"]["rate"], 1.25);
}

#[test]
fn continue_and_finish_frames_carry_action_and_task_id() {
    let cont = tts_continue_task_frame("task-1", "你好");
    assert_eq!(cont["header"]["action"], "continue-task");
    assert_eq!(cont["header"]["task_id"], "task-1");
    assert_eq!(cont["payload"]["input"]["text"], "你好");

    let fin = tts_finish_task_frame("task-1");
    assert_eq!(fin["header"]["action"], "finish-task");
    assert_eq!(fin["payload"]["input"], json!({}));
}

#[test]
fn task_failed_event_maps_message_then_code_then_fallback() {
    let value = json!({
        "header": { "event": "task-failed", "error_message": "quota exceeded" },
    });
    let msg = crate::tts::dash_ws::task_failed_message(&value);
    assert_eq!(msg, "quota exceeded");

    let value = json!({ "header": { "event": "task-failed", "error_code": "Throttling" } });
    assert_eq!(crate::tts::dash_ws::task_failed_message(&value), "Throttling");

    let value = json!({ "header": { "event": "task-failed" } });
    assert_eq!(crate::tts::dash_ws::task_failed_message(&value), "task failed");
}

#[test]
fn stream_event_audio_equality_carries_chunk() {
    let event = TtsStreamEvent::Audio(vec![1, 2, 3]);
    assert_eq!(event, TtsStreamEvent::Audio(vec![1, 2, 3]));
}

#[tokio::test]
#[ignore = "requires DASHSCOPE_API_KEY + network access"]
async fn dashscope_ws_live_smoke_first_packet_latency() {
    let key = std::env::var("DASHSCOPE_API_KEY").unwrap_or_default();
    assert!(!key.is_empty(), "set DASHSCOPE_API_KEY to run the live smoke");
    let tts = DashWsCloudTts::new(
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
        key,
        "cosyvoice-v3-flash",
    )
    .expect("construct");
    let started = std::time::Instant::now();
    let mut session = tts.start(&Default::default()).await.expect("start session");
    let connected_ms = started.elapsed().as_millis();

    let synth_started = std::time::Instant::now();
    session
        .push_text("今天天气真不错，我们去公园散步吧。")
        .await
        .expect("push text");
    // duplex 模式必须 finish-task：服务端收完文本才结束任务并回 task-finished，
    // 否则在音频流尽后等待后续输入直至任务超时（实测 23 s）。
    session.finish().await.expect("finish task");
    let mut first_packet_ms = None;
    let mut pcm_len = 0usize;
    while let Some(event) = session.next_event().await {
        match event {
            TtsStreamEvent::Audio(chunk) => {
                if first_packet_ms.is_none() {
                    first_packet_ms =
                        Some(synth_started.elapsed().as_millis());
                }
                pcm_len += chunk.len();
            }
            TtsStreamEvent::Error(message) => panic!("upstream error: {message}"),
            TtsStreamEvent::Finished => break,
        }
    }
    println!(
        "ws 线实测：连接+task-started {connected_ms} ms；首包 {} ms；音频 {} 字节（{} ms 音频）",
        first_packet_ms.expect("at least one audio packet"),
        pcm_len,
        pcm_len / 48, // 24 kHz × 16 bit × 单声道 = 48 B/ms
    );
}
