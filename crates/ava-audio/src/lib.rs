//! ava-audio：音频能力库（STT 语音→文本 + TTS 文本→语音）。
//!
//! 低层可测试 crate：不依赖 `ava-providers` / `ava-transcript` / `tauri`，不读环境变量——
//! base_url、api_key、模型目录均由调用方（ava-server）注入。
//!
//! 子域：
//! - [`stt`]：语音识别（整段转写 + 实时流式），设计见 `docs/ava-audio/design/ava-stt-design.md`；
//! - [`tts`]：语音合成（一期云端 SSE 线），设计见 `docs/ava-audio/design/ava-tts-design.md`。

pub mod stt;
pub mod tts;
