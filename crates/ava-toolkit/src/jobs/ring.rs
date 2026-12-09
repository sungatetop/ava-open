//! 有界输出环：retention、消费游标与观察偏移分离（对齐 dsh OutputRing）。
//!
//! 不变量：
//! - 追加整块落地，随后按容量裁剪最老数据（可部分裁剪 chunk 头部，UTF-8 安全）；
//! - `total` 永不回退，`earliest` 单调前移；`earliest > 0` 即曾有字节丢失，
//!   读取区间跨过丢弃点时以 `lossy = true` 诚实标注；
//! - 消费游标由调用方显式推进（registry 托管），`read_at` 不推进任何状态。

use std::collections::VecDeque;

/// 输出通道。`Log` 为生产者旁白，仅观察者可见（不进模型消费读）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Channel {
    Stdout,
    Stderr,
    Log,
}

/// 一段带绝对偏移的输出（偏移为字节，文本按块整体落地）。
#[derive(Clone, Debug)]
pub struct Chunk {
    pub at: u64,
    pub text: String,
    pub channel: Channel,
}

/// 一次读取的结果快照。
#[derive(Clone, Debug, Default)]
pub struct RingRead {
    pub chunks: Vec<Chunk>,
    /// 前进后的游标（消费读 = 推进后的位置；观察读 = 环内 `total`）。
    pub next: u64,
    /// 读取区间内有 retention 丢弃。
    pub lossy: bool,
}

/// 有界 FIFO 输出环。
pub struct OutputRing {
    cap: usize,
    chunks: VecDeque<Chunk>,
    total: u64,
    earliest: u64,
    cursor: u64,
}

impl OutputRing {
    pub fn new(cap: usize) -> Self {
        Self { cap: cap.max(1), chunks: VecDeque::new(), total: 0, earliest: 0, cursor: 0 }
    }

    /// 已落地总字节数。
    pub fn total(&self) -> u64 {
        self.total
    }

    /// 环内最早保留的字节偏移。
    pub fn earliest(&self) -> u64 {
        self.earliest
    }

    /// 追加一块输出（空文本忽略）；随后按 `cap` 裁剪。
    pub fn append(&mut self, channel: Channel, text: impl Into<String>) {
        let text = text.into();
        if text.is_empty() {
            return;
        }
        let chunk = Chunk { at: self.total, text, channel };
        self.total += chunk.text.len() as u64;
        self.chunks.push_back(chunk);
        self.trim_to(self.cap as u64);
    }

    /// 终态收缩：settle 后把 retention 收紧到 `settled_cap`（对齐 dsh 环收缩）。
    pub fn settle_trim(&mut self, settled_cap: usize) {
        self.trim_to(settled_cap.max(1) as u64);
    }

    /// 消费式读取：自托管游标读到当前 `total`，**排除 `Log`**，推进游标。
    pub fn read(&mut self) -> RingRead {
        let from = self.cursor;
        let to = self.total;
        let lossy = from < self.earliest;
        let chunks: Vec<Chunk> = self
            .chunks
            .iter()
            .filter(|c| c.channel != Channel::Log)
            .filter(|c| c.at + c.text.len() as u64 > from)
            .map(|c| {
                let mut c = c.clone();
                if c.at < from {
                    let cut = (from - c.at) as usize;
                    let idx = forward_boundary(&c.text, cut);
                    c.text = c.text[idx..].to_string();
                    c.at = from;
                }
                c
            })
            .collect();
        self.cursor = to;
        RingRead { chunks, next: to, lossy }
    }

    /// 观察式偏移读：不推进消费游标，**包含 `Log`**。
    pub fn read_at(&self, from: u64) -> RingRead {
        let lossy = from < self.earliest;
        let chunks = self
            .chunks
            .iter()
            .filter(|c| c.at + c.text.len() as u64 > from)
            .map(|c| {
                let mut c = c.clone();
                if c.at < from {
                    let cut = (from - c.at) as usize;
                    let idx = forward_boundary(&c.text, cut);
                    c.text = c.text[idx..].to_string();
                    c.at = from;
                }
                c
            })
            .collect();
        RingRead { chunks, next: self.total, lossy }
    }

    /// 导出全部保留内容（stdout/stderr 按落地序，**排除 `Log`**）——
    /// settle 转存用（必须在 `settle_trim` 收缩前调用）。
    pub fn export(&self) -> String {
        let mut out = String::new();
        for chunk in &self.chunks {
            if chunk.channel != Channel::Log {
                out.push_str(&chunk.text);
            }
        }
        out
    }

    /// 把保留区间收紧到 `limit` 字节（丢最老，可部分裁剪 chunk 头部）。
    fn trim_to(&mut self, limit: u64) {
        while self.total - self.earliest > limit {
            let Some(front) = self.chunks.front_mut() else {
                // 空环：全部字节均已不在环内（不应发生，防御性归位）。
                self.earliest = self.total;
                return;
            };
            let overflow = self.total - self.earliest - limit;
            let front_len = front.text.len() as u64;
            if front_len <= overflow {
                self.earliest += front_len;
                self.chunks.pop_front();
            } else {
                let idx = forward_boundary(&front.text, overflow as usize);
                front.text = front.text[idx..].to_string();
                front.at += overflow;
                self.earliest += overflow;
            }
        }
    }
}

/// 返回 `>= cut` 的第一个 UTF-8 字符边界（丢尾侧多出的半个字符属 retention）。
fn forward_boundary(s: &str, cut: usize) -> usize {
    let mut i = cut.min(s.len());
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

#[cfg(test)]
#[path = "ring_tests.rs"]
mod tests;
