//! WS 传输层控制帧过滤（实时链路专用，realtime.rs 经 [`TolerantControlFrames`] 挂载）。
//!
//! 背景：DashScope realtime 服务端会发送 >125B 的 ping/close 控制帧（违反 RFC 6455 §5.5），
//! 而 tungstenite 0.29 对控制帧长度做硬编码校验（`protocol/mod.rs`，无配置开关），读到违规帧
//! 直接以 `ControlFrameTooBig` 断连；tokio-websockets / fastwebsockets 同样严格，Rust 生态
//! 无现成宽容实现（Python websocket-client / Node ws 等主流实现均宽容，DashScope 官方 SDK
//! 即依赖该宽容行为）。
//!
//! 方案：在 TLS 与 tungstenite 协议层之间插入本过滤层——只改写违规控制帧，其余字节原样透传：
//! - ping/pong（>125B）→ 同 opcode 空 payload 帧（ping 由 tungstenite 自动回 pong 保活）；
//! - close（>125B）→ 保留 2B 关闭码、reason 截断至合规长度（UTF-8 边界对齐）；
//! - 数据帧（text/binary/continuation）与合规控制帧原样透传；写路径全透传。
//!
//! 握手透传：tungstenite 握手阶段读到的是 HTTP 升级响应（非 WS 帧），若按帧解析会把
//! 响应字节误判为帧、把「不完整误判帧」的尾部扣在缓冲里，导致握手永远读不完（死锁）。
//! 因此读路径在看到响应头结束标记 `\r\n\r\n` 之前纯透传，之后才启用帧过滤。
//!
//! 设计前提：该层仅服务 realtime JSON 事件流（帧长 KB 级）；入站缓冲超 [`MAX_BUFFERED_BYTES`]
//! 视为异常并断连，防止异常对端以超大帧耗尽内存。

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Buf as _;
use tokio::io::AsyncRead;
use tokio::io::AsyncWrite;
use tokio::io::ReadBuf;

/// 入站缓冲安全阀：单帧攒齐所需字节的上限（realtime 事件为 JSON 文本，KB 级，余量充足）。
const MAX_BUFFERED_BYTES: usize = 8 * 1024 * 1024;

/// 单次从底层拉取的块大小。
const CHUNK_BYTES: usize = 16 * 1024;

/// HTTP 升级响应头结束标记：见到它之前读路径按 HTTP 纯透传（见模块文档「握手透传」）。
const HANDSHAKE_END: &[u8] = b"\r\n\r\n";

/// 已解析出的帧布局（对 [`TolerantControlFrames::pending`] 头部的只读视图）。
#[derive(Debug, Clone, Copy)]
struct FrameLayout {
    /// 帧 opcode（低 4 位）。
    opcode: u8,
    /// 固定头长度（2B 基础 + 扩展长度字段 + 可选 4B mask key）。
    header_len: usize,
    /// payload 长度。
    payload_len: usize,
    /// 整帧字节长 = header_len + payload_len。
    total: usize,
}

impl FrameLayout {
    /// 控制帧判定（RFC 6455：opcode ≥ 0x8 为控制帧）。
    fn is_control(&self) -> bool {
        self.opcode >= 0x8
    }
}

/// 从 `buf` 头部解析一个完整 WS 帧；字节不足返回 None（调用方继续攒）。
///
/// 读写方向为「服务端 → 客户端」，帧按协议不 mask；若 mask 位被置（违规），仍按其布局
/// 定位帧边界（头长含 4B mask key），payload 内容不动，交由上层协议实现校验。
fn scan_frame(buf: &[u8]) -> Option<FrameLayout> {
    if buf.len() < 2 {
        return None;
    }
    let opcode = buf[0] & 0x0F;
    let masked = buf[1] & 0x80 != 0;
    let (extra, payload_len) = match buf[1] & 0x7F {
        len if len < 126 => (0usize, len as usize),
        126 => {
            if buf.len() < 4 {
                return None;
            }
            (2, u16::from_be_bytes([buf[2], buf[3]]) as usize)
        }
        // 32 位平台防护：u64 超出 usize 视为超大帧，交给缓冲上限兜底断连。
        127 => {
            if buf.len() < 10 {
                return None;
            }
            let raw = u64::from_be_bytes(buf[2..10].try_into().ok()?);
            (8, usize::try_from(raw).unwrap_or(usize::MAX))
        }
        _ => return None,
    };
    let header_len = 2 + extra + usize::from(masked) * 4;
    let total = header_len.checked_add(payload_len)?;
    if buf.len() < total {
        return None;
    }
    Some(FrameLayout { opcode, header_len, payload_len, total })
}

/// 在 `haystack` 中查找 `needle` 首次出现的偏移。
fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// 缓冲尾部与 [`HANDSHAKE_END`] 前缀匹配的长度（0..=3），用于标记跨块拼接。
fn marker_prefix_len(buf: &[u8]) -> usize {
    (1..HANDSHAKE_END.len()).rev().find(|&n| buf.ends_with(&HANDSHAKE_END[..n])).unwrap_or(0)
}

/// WS 传输层控制帧过滤：读路径改写违规大控制帧，写路径透传。
///
/// 典型组装：`TolerantControlFrames::new(tls_stream)` → `tokio_tungstenite::client_async`。
pub struct TolerantControlFrames<S> {
    inner: S,
    /// 从底层读到、尚未处理完的字节（握手期滞留的标记前缀 / 帧过滤期的不完整残帧）。
    pending: bytes::BytesMut,
    /// 已改写/透传、等待交给上层的帧字节。
    out: bytes::BytesMut,
    /// 客户端握手是否已完成（见到响应头结束标记）；完成前读路径纯透传。
    handshake_done: bool,
}

impl<S> TolerantControlFrames<S> {
    /// 包裹底层传输流（TCP / TLS 均可）。
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            pending: bytes::BytesMut::new(),
            out: bytes::BytesMut::new(),
            handshake_done: false,
        }
    }
}

impl<S> AsyncRead for TolerantControlFrames<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            if !this.out.is_empty() {
                let n = buf.remaining().min(this.out.len());
                buf.put_slice(&this.out[..n]);
                let _ = this.out.split_to(n);
                return Poll::Ready(Ok(()));
            }
            if this.handshake_done {
                this.filter_frames();
            } else {
                this.filter_handshake();
            }
            if !this.out.is_empty() {
                continue;
            }
            let mut chunk = [0u8; CHUNK_BYTES];
            let mut read_buf = ReadBuf::new(&mut chunk);
            match Pin::new(&mut this.inner).poll_read(cx, &mut read_buf) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(())) => {}
            }
            let filled = read_buf.filled();
            if filled.is_empty() {
                // EOF：残余字节（异常截断的残帧）原样透传，随后下次调用返回 EOF。
                this.out = std::mem::take(&mut this.pending);
                if this.out.is_empty() {
                    return Poll::Ready(Ok(()));
                }
                continue;
            }
            this.pending.extend_from_slice(filled);
            if this.pending.len() > MAX_BUFFERED_BYTES {
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "ws filter: inbound buffer exceeded limit (oversized frame?)",
                )));
            }
        }
    }
}

impl<S> AsyncWrite for TolerantControlFrames<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

impl<S> TolerantControlFrames<S> {
    /// 握手期读处理：HTTP 升级响应原样透传，见到响应头结束标记后切换到帧过滤。
    ///
    /// 标记可能跨读块边界（如一块以 `\r\n\r` 结尾、下一块以 `\n` 开头），故标记未出现时
    /// 扣留尾部最多 3 字节（标记前缀），其余透传，等下一块拼接后再判。
    fn filter_handshake(&mut self) {
        if let Some(i) = find_subslice(&self.pending, HANDSHAKE_END) {
            let head = self.pending.split_to(i + HANDSHAKE_END.len());
            self.out.extend_from_slice(&head);
            self.handshake_done = true;
            return;
        }
        let hold = marker_prefix_len(&self.pending);
        let pass_len = self.pending.len() - hold;
        if pass_len > 0 {
            let head = self.pending.split_to(pass_len);
            self.out.extend_from_slice(&head);
        }
    }

    /// 从 `pending` 解析尽可能多的完整帧并写入 `out`（违规控制帧就地改写）。
    fn filter_frames(&mut self) {
        while let Some(frame) = scan_frame(&self.pending) {
            if !frame.is_control() || frame.payload_len <= 125 {
                // 数据帧与合规控制帧：原样透传。
                let bytes = self.pending.split_to(frame.total);
                self.out.extend_from_slice(&bytes);
                continue;
            }
            let rewritten = self.rewrite_control(&frame);
            self.pending.advance(frame.total);
            self.out.extend_from_slice(&rewritten);
        }
    }

    /// 把违规大控制帧改写为合规帧（payload 视图取自 `pending` 头部）。
    fn rewrite_control(&self, frame: &FrameLayout) -> Vec<u8> {
        let payload = &self.pending[frame.header_len..frame.total];
        let fin_opcode = self.pending[0];
        match frame.opcode {
            // close：保留关闭码 + reason 截断至 ≤123B（2B code 合计 ≤125B），并对齐 UTF-8 边界，
            // 避免截断在多字节字符中间导致上层 UTF-8 校验失败。
            0x8 => {
                let mut out = vec![fin_opcode];
                if payload.len() >= 2 {
                    let reason = &payload[2..];
                    let mut end = reason.len().min(125 - 2);
                    while end > 0 && reason[end] & 0xC0 == 0x80 {
                        end -= 1;
                    }
                    out.push((2 + end) as u8);
                    out.extend_from_slice(&payload[..2]);
                    out.extend_from_slice(&reason[..end]);
                } else {
                    out.push(0);
                }
                out
            }
            // ping/pong：改写为空 payload（tungstenite 收 ping 自动回 pong，保活语义保留）。
            _ => vec![fin_opcode, 0],
        }
    }
}

#[cfg(test)]
#[path = "ws_filter_tests.rs"]
mod tests;
