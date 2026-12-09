//! TTS Agent 工具：`speak` 单工具形态（设计文档 `ava-tts-design.md` §3.3）。
//!
//! 入参 `{text, voice?}`：整段合成并落盘 `<partition>/audio/tts/<hash>.wav`，
//! 返回文件路径与音频元数据（sample_rate/duration/bytes/cached）。注册条件：
//! `tts.enabled=true`（装配侧过滤）；免审批（metadata low，对齐 comfy 工具族）。

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_harness::transcript::UserPartition;
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};

use crate::tts_service::TtsService;

/// 结果归一：`content` = `Value::to_string()`（模型面），`details` = 结构化 value（UI/日志面）。
fn native_result(value: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text {
            text: value.to_string(),
        }],
        details: value,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}

/// 构造 speak 工具（装配时在目标分区 `enabled_in` 才调用）。
pub fn speak_tools(service: &Arc<TtsService>, partition: UserPartition) -> Vec<Arc<dyn AgentTool>> {
    vec![Arc::new(SpeakTool {
        service: Arc::clone(service),
        partition,
    })]
}

/// speak 工具：文本 → WAV 文件（产物落工具所属分区的 `audio/tts`）。
struct SpeakTool {
    service: Arc<TtsService>,
    partition: UserPartition,
}

impl AgentTool for SpeakTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "speak".into(),
            description: Some(
                "把文本合成为语音文件（WAV），返回本地路径、时长等信息，供前端播放或落盘交付。\
                 适合朗读、播报、配音等需要产出音频的场景；普通文字回复无需调用本工具。"
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "text": {"type": "string", "description": "要朗读的文本"},
                    "voice": {"type": "string", "description": "音色名（可选，缺省用设置页配置的音色）"}
                },
                "required": ["text"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("tts")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let service = Arc::clone(&self.service);
        let partition = self.partition.clone();
        let text = call
            .arguments
            .get("text")
            .and_then(Value::as_str)
            .map(String::from);
        let voice = call
            .arguments
            .get("voice")
            .and_then(Value::as_str)
            .map(String::from);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let Some(text) = text else {
                return Err(ToolFailure::message("text is required"));
            };
            if !service.enabled_in(&partition) {
                return Err(ToolFailure::message("TTS 未启用（设置 → 语音合成）"));
            }
            // 长合成期间取消令牌命中即放弃等待（已落盘产物不受影响，下次命中缓存）。
            let result = tokio::select! {
                result = service.speak_to_file_in(&partition, &text, voice.as_deref()) => result,
                _ = cancel.cancelled() => {
                    return Ok(native_result(json!({ "cancelled": true })));
                }
            };
            result
                .map(native_result)
                .map_err(|e| ToolFailure::message(e.to_string()))
        })
    }
}

#[cfg(test)]
#[path = "tts_tools_tests.rs"]
mod tests;
