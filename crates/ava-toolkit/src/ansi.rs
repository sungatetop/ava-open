//! ANSI 转义序列剥离器：清洗 ConPTY/伪终端输出，供 PTY reader 线程使用。
//!
//! 手写状态机（~60 行）而非引入 strip-ansi-escapes 依赖：
//! - CSI（`ESC [ ... final`）与 OSC（`ESC ] ... BEL|ST`）是伪终端输出中最常见的两类序列；
//! - 其余单字符/中间字节转义按「读到 final 字节即回到 Ground」处理；
//! - `\r` 剔除（ConPTY 对每行输出 `\r\n`，保留 `\n` 即可）；DEL 与其余 C0 控制字符剔除；
//! - UTF-8 跨块：8KB read 边界可能切在多字节字符中间，尾部不完整字节缓存到下次 feed。

/// 状态机状态：Ground（正文）/ Esc（刚收到 ESC）/ Csi（`ESC [` 参数段）/ Osc（`ESC ]` OSC 段）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Esc,
    Csi,
    Osc,
    /// OSC 的 ST 终止符 `ESC \`：已收到 OSC 内的 ESC。
    OscEsc,
}

/// 增量 ANSI 剥离器：`feed` 喂原始字节，剥离后的正文追加到输出 `String`。
pub(crate) struct AnsiStripper {
    state: State,
    /// 上次 feed 末尾不完整的 UTF-8 多字节序列（最多 3 字节）。
    carry: Vec<u8>,
}

impl AnsiStripper {
    pub(crate) fn new() -> Self {
        Self { state: State::Ground, carry: Vec::new() }
    }

    /// 喂入一块原始输出字节，将剥离转义后的正文追加到 `out`。
    pub(crate) fn feed(&mut self, input: &[u8], out: &mut String) {
        let mut bytes = std::mem::take(&mut self.carry);
        bytes.extend_from_slice(input);
        match std::str::from_utf8(&bytes) {
            Ok(s) => self.strip_str(s, out),
            Err(e) => {
                // 尾部不完整的 UTF-8 序列：先处理完整前缀，尾字节留待下次。
                if let Ok(s) = std::str::from_utf8(&bytes[..e.valid_up_to()]) {
                    self.strip_str(s, out);
                }
                self.carry = bytes[e.valid_up_to()..].to_vec();
                // 超过 3 字节仍不完整说明是非法序列，丢弃防止无限累积。
                if self.carry.len() > 3 {
                    self.carry.clear();
                }
            }
        }
    }

    fn strip_str(&mut self, s: &str, out: &mut String) {
        for c in s.chars() {
            match self.state {
                State::Ground => match c {
                    '\x1b' => self.state = State::Esc,
                    '\r' | '\x7f' => {}
                    c if (c as u32) < 0x20 && c != '\n' && c != '\t' => {}
                    c => out.push(c),
                },
                State::Esc => match c {
                    '[' => self.state = State::Csi,
                    ']' => self.state = State::Osc,
                    '\x1b' => {}
                    c if (' '..='/').contains(&c) => {}
                    _ => self.state = State::Ground,
                },
                State::Csi => match c {
                    c if ('0'..='?').contains(&c) || (' '..='/').contains(&c) => {}
                    _ => self.state = State::Ground,
                },
                State::Osc => match c {
                    '\x07' => self.state = State::Ground,
                    '\x1b' => self.state = State::OscEsc,
                    _ => {}
                },
                State::OscEsc => {
                    // ST = `ESC \`；其他字符视为 OSC 异常终止，回到正文。
                    if c == '\\' {
                        self.state = State::Ground;
                    } else if c == '\x1b' {
                        self.state = State::OscEsc;
                    } else {
                        self.state = State::Ground;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "ansi_tests.rs"]
mod tests;
