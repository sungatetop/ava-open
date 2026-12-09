//! 极简 SSE 解析器：按 `\n\n` 切分事件，解析 `event:` / `data:` 字段。

use crate::error::{ApiError, Result};

/// 一个解析出的 SSE 事件。
#[derive(Debug, Clone)]
pub struct SseEvent {
    pub event: String,
    pub data: String,
}

/// 增量 SSE 解析器（有状态）。
///
/// 用字节缓冲累积，避免多字节 UTF-8 字符跨 chunk 边界时被误判为非法 UTF-8
/// （DeepSeek reasoner 返回中文 thinking 时常见）。
#[derive(Debug, Default)]
pub struct SseParser {
    buffer: Vec<u8>,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// 推入一块字节数据，返回解析出的完整事件。
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<SseEvent>> {
        self.buffer.extend_from_slice(chunk);
        let mut events = Vec::new();
        loop {
            // 在字节层面查找 \n\n 分隔符。
            let sep = find_double_newline(&self.buffer);
            let Some(idx) = sep else { break };
            let block_bytes = self.buffer[..idx].to_vec();
            self.buffer.drain(..idx + 2);
            let block = String::from_utf8(block_bytes).map_err(|_| {
                ApiError::InvalidSseFrame("非 UTF-8 的 SSE 数据块".to_string())
            })?;
            events.push(parse_block(&block)?);
        }
        Ok(events)
    }

    /// 刷新剩余缓冲（流结束时调用），返回残留事件。
    pub fn finish(&mut self) -> Result<Vec<SseEvent>> {
        let remaining = std::mem::take(&mut self.buffer);
        if remaining.is_empty() || remaining.iter().all(u8::is_ascii_whitespace) {
            return Ok(Vec::new());
        }
        let block = String::from_utf8(remaining).map_err(|_| {
            ApiError::InvalidSseFrame("非 UTF-8 的 SSE 数据块".to_string())
        })?;
        Ok(vec![parse_block(&block)?])
    }
}

/// 在字节切片中查找 `\n\n` 分隔符的起始下标（SSE 标准事件分隔）。
fn find_double_newline(buf: &[u8]) -> Option<usize> {
    buf.windows(2).position(|w| w == b"\n\n")
}

fn parse_block(block: &str) -> Result<SseEvent> {
    let mut event = String::from("message");
    let mut data = String::new();
    for line in block.lines() {
        if let Some(value) = line.strip_prefix("event:") {
            event = value.trim().to_string();
        } else if let Some(value) = line.strip_prefix("data:") {
            data.push_str(value.trim());
            data.push('\n');
        }
    }
    // 去掉末尾多余的换行
    while data.ends_with('\n') {
        data.pop();
    }
    Ok(SseEvent { event, data })
}

#[cfg(test)]
#[path = "sse_tests.rs"]
mod tests;
