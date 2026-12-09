//! `ws_filter` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use tokio::io::AsyncReadExt;

/// 测试用底层流：固定块大小吐数据，模拟慢速/分块读取。
struct ChunkyReader {
    data: Vec<u8>,
    pos: usize,
    chunk: usize,
}

impl ChunkyReader {
    fn new(data: Vec<u8>, chunk: usize) -> Self {
        Self { data, pos: 0, chunk }
    }
}

impl AsyncRead for ChunkyReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let end = (self.pos + self.chunk).min(self.data.len());
        buf.put_slice(&self.data[self.pos..end]);
        self.pos = end;
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for ChunkyReader {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// 构造服务端方向帧（不 mask）。
fn frame(opcode: u8, payload: &[u8], fin: bool) -> Vec<u8> {
    let mut out = vec![opcode | if fin { 0x80 } else { 0x00 }];
    match payload.len() {
        0..=125 => out.push(payload.len() as u8),
        126..=0xFFFF => {
            out.push(126);
            out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        _ => {
            out.push(127);
            out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
    }
    out.extend_from_slice(payload);
    out
}

/// 解析帧序列为 (opcode, payload) 列表（测试断言用）。
fn parse_frames(mut bytes: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut frames = Vec::new();
    while !bytes.is_empty() {
        let layout = scan_frame(bytes).unwrap_or_else(|| panic!("truncated frame in output"));
        let payload = bytes[layout.header_len..layout.total].to_vec();
        frames.push((layout.opcode, payload));
        bytes = &bytes[layout.total..];
    }
    frames
}

/// 读 wrapper 至 EOF，收集全部输出字节。
async fn read_all(filter: &mut TolerantControlFrames<ChunkyReader>) -> Vec<u8> {
    let mut out = Vec::new();
    filter.read_to_end(&mut out).await.unwrap();
    out
}

/// 模拟 101 升级响应：wrapper 见到结束标记后从握手透传切换到帧过滤。
const MOCK_HANDSHAKE: &[u8] =
    b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: x\r\n\r\n";

/// 断言输出以模拟握手响应开头（原样透传），返回其后的帧字节。
fn strip_handshake(raw: &[u8]) -> &[u8] {
    assert!(raw.starts_with(MOCK_HANDSHAKE), "handshake header must pass through verbatim");
    &raw[MOCK_HANDSHAKE.len()..]
}

#[tokio::test]
async fn data_and_compliant_control_frames_pass_through() {
    let text = frame(0x1, br#"{"type":"session.created"}"#, true);
    let ping = frame(0x9, b"ka", true);
    let pong = frame(0xA, b"kb", true);
    let input = [MOCK_HANDSHAKE, &text[..], &ping[..], &pong[..]].concat();

    let mut filter = TolerantControlFrames::new(ChunkyReader::new(input.clone(), 7));
    assert_eq!(read_all(&mut filter).await, input);
}

#[tokio::test]
async fn handshake_marker_survives_chunk_boundaries() {
    // 标记 \r\n\r\n 被不同块边界拆开（完整在前一块 / 拆 1~3B 到下一块 / 与帧同块），
    // 握手响应必须原样透传且随后帧过滤正常启用（chunk=77..81 恰好扫过各切分点）。
    let text = frame(0x1, b"ok", true);
    let input = [MOCK_HANDSHAKE, &text[..]].concat();
    for chunk in [77usize, 78, 79, 80, 81, 4096] {
        let mut filter = TolerantControlFrames::new(ChunkyReader::new(input.clone(), chunk));
        assert_eq!(read_all(&mut filter).await, input, "chunk={chunk}");
    }
}

#[tokio::test]
async fn oversized_ping_is_rewritten_to_empty() {
    let big_ping = frame(0x9, &[0xAB; 200], true);
    let text = frame(0x1, b"after", true);
    let input = [MOCK_HANDSHAKE, &big_ping[..], &text[..]].concat();

    let mut filter = TolerantControlFrames::new(ChunkyReader::new(input, 5));
    let frames = parse_frames(strip_handshake(&read_all(&mut filter).await));
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].0, 0x9);
    assert!(frames[0].1.is_empty(), "ping payload should be emptied");
    assert_eq!(frames[1], (0x1, b"after".to_vec()));
}

#[tokio::test]
async fn oversized_pong_is_rewritten_to_empty() {
    let big_pong = frame(0xA, &[0xCD; 130], true);
    // 大块读取：握手响应与违规 pong 同块到达，标记切换后立即启用过滤。
    let mut filter =
        TolerantControlFrames::new(ChunkyReader::new([MOCK_HANDSHAKE, &big_pong[..]].concat(), 4096));
    let frames = parse_frames(strip_handshake(&read_all(&mut filter).await));
    assert_eq!(frames, vec![(0xA, Vec::new())]);
}

#[tokio::test]
async fn oversized_close_keeps_code_and_truncates_reason() {
    // code 1007 + 176B UTF-8 reason（含多字节中文，验证边界对齐）。
    let reason = "The free tier of the model has been exhausted，请前往管理台开启付费模式。".repeat(3);
    let mut close_payload = 1007u16.to_be_bytes().to_vec();
    close_payload.extend_from_slice(reason.as_bytes());
    let input = frame(0x8, &close_payload, true);

    let mut filter =
        TolerantControlFrames::new(ChunkyReader::new([MOCK_HANDSHAKE, &input[..]].concat(), 3));
    let frames = parse_frames(strip_handshake(&read_all(&mut filter).await));
    assert_eq!(frames.len(), 1);
    let (opcode, payload) = &frames[0];
    assert_eq!(*opcode, 0x8);
    assert!(payload.len() <= 125, "close payload must be compliant: {}", payload.len());
    assert_eq!(&payload[..2], 1007u16.to_be_bytes().as_slice(), "close code must be kept");
    // reason 截断后仍是合法 UTF-8，且为原始 reason 的前缀。
    let truncated = std::str::from_utf8(&payload[2..]).unwrap();
    assert!(reason.starts_with(truncated));
}

#[tokio::test]
async fn fragmented_data_frames_pass_through() {
    // 一条消息拆 fin=0 text + fin=1 continuation。
    let head = frame(0x1, b"hel", false);
    let tail = frame(0x0, b"lo", true);
    let input = [MOCK_HANDSHAKE, &head[..], &tail[..]].concat();

    let mut filter = TolerantControlFrames::new(ChunkyReader::new(input.clone(), 2));
    assert_eq!(read_all(&mut filter).await, input);
}

#[tokio::test]
async fn eof_passes_truncated_remainder_through() {
    // 残帧（不完整）+ EOF：标记之后的残余字节原样透传。
    let full = frame(0x1, b"complete", true);
    let truncated = &full[..full.len() - 2];
    let input = [MOCK_HANDSHAKE, truncated].concat();
    let mut filter = TolerantControlFrames::new(ChunkyReader::new(input.clone(), 100));
    assert_eq!(read_all(&mut filter).await, input);
}
