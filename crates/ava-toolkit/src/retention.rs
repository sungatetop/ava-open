//! 工具输出留存机制库：有界的面向模型输出 + 如实的省略元数据。
//!
//! 对齐 dsh `@deepseek-ai/dsh-output-retention` 语义：
//! - [`ItemRetainer`] 保留有序逻辑单元（路径、匹配项、来源）的 head 窗口，
//!   调用方持续送入每个已观察单元，省略计数因此精确；
//! - [`TextRetainer`] 按字节保留 head / tail / headTail 文本流（子进程管道与
//!   HTTP 正文都是字节流），切口处修剪不完整 UTF-8 序列，返回文本绝不因切割
//!   引入替换字符，码点也绝不跨被省略的中间部分重建；
//! - [`describe_omitted`] / [`format_retention_notice`] 输出标准化省略子句，
//!   恢复指引由工具提供——只有工具知道恢复动作（机制与业务分离）。
//!
//! 本模块只回答机制问题「保留了什么、省略了什么」：零 IO、零事件、零业务
//! 语义。分组、行号、spill 文件与提供方错误仍归工具负责。[`RetainedText::truncated`]
//! 与 [`RetainedItems::truncated`] 是预算事实（retainer 因上限省略了本可获得的
//! 内容），绝不表示上游不完整——权限失败、跳过二进制、提供方部分失败等留在
//! 工具领域字段中，绝不并入 `truncated`。

use std::collections::VecDeque;

/// 省略量。retainer 观察到的每个单元/字节都被计数，因此 [`Omitted::Exact`]
/// 精确；[`Omitted::Unknown`] 保留给调用方自行省略且未提供计数的场景，
/// retainer 本身不产生它。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Omitted {
    /// 未省略任何内容。
    None,
    /// 精确省略数。
    Exact(usize),
    /// 调用方省略但未提供计数。
    Unknown,
}

/// 一次 `push` 的决策。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PushDecision {
    /// 该单元 / 本分片的全部内容是否被保留（未丢弃任何部分）。
    pub kept: bool,
    /// 累计：retainer 是否已因预算省略过内容。
    pub truncated: bool,
}

/// 省略量的计量单位（[`describe_omitted`] 的名词）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetentionUnit {
    Items,
    Bytes,
    Chars,
    Lines,
}

impl RetentionUnit {
    fn as_str(self) -> &'static str {
        match self {
            RetentionUnit::Items => "items",
            RetentionUnit::Bytes => "bytes",
            RetentionUnit::Chars => "chars",
            RetentionUnit::Lines => "lines",
        }
    }
}

/// 留存策略种类（通知描述用，无预算载荷）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetainStrategy {
    Head,
    Tail,
    HeadTail,
}

/// 通知中的预算上限形态：单窗口或 head/tail 双窗口。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetentionLimit {
    Single(usize),
    Dual { head: usize, tail: usize },
}

/// 一次留存结果的中性、工具无关描述——[`format_retention_notice`] 的输入。
/// 只携带机制事实（策略、单位、上限、保留数、[`Omitted`]）；恢复措辞由
/// 工具经 `recovery` 闭包提供。
#[derive(Debug, Clone)]
pub struct RetentionNotice {
    /// 工具/范围标签，如 `grep`、`web_fetch`、`bash stdout`。
    pub scope: String,
    pub strategy: RetainStrategy,
    pub unit: RetentionUnit,
    pub limit: RetentionLimit,
    /// 实际保留的单元/字节数。
    pub kept: usize,
    pub omitted: Omitted,
}

/// [`Omitted`] 的中性、防伪精确措辞：`Exact` 打印计数（`Omitted 3 items.`）；
/// `Unknown` 不打印计数（调用方未提供）；`None` 为空串。
pub fn describe_omitted(omitted: Omitted, unit: RetentionUnit) -> String {
    match omitted {
        Omitted::None => String::new(),
        Omitted::Exact(count) => format!("Omitted {count} {}.", unit.as_str()),
        Omitted::Unknown => format!("More {} were omitted.", unit.as_str()),
    }
}

/// 把 [`RetentionNotice`] 变成一行页脚：库拥有的标准化省略子句
/// （[`describe_omitted`]）拼接工具自有的恢复指引。库绝不拥有恢复措辞——
/// 只有工具知道动作（「收窄模式」「读取 spill 文件」）。任一半可为空，
/// 两半以单个空格拼接。
pub fn format_retention_notice(
    notice: &RetentionNotice,
    recovery: impl FnOnce(&RetentionNotice) -> String,
) -> String {
    [describe_omitted(notice.omitted.clone(), notice.unit), recovery(notice)]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// [`ItemRetainer::finish`] 的结果。`seen` 是 retainer 观察到的单元数
/// （不必等于上游总数）；`kept` 即 `items.len()`，显式给出以免通知格式化
/// 方重新计数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetainedItems<T> {
    pub items: Vec<T>,
    pub truncated: bool,
    pub seen: usize,
    pub kept: usize,
    pub omitted: Omitted,
}

/// 有界化有序逻辑单元流，保留前 `max_items` 个（head）。分组、排序、路径
/// 映射、逐项预览截断与任何 `incomplete` 状态都在 retainer 之外：它只计数
/// 与保留。调用方送入已准备好的逻辑单元，`finish` 后自行对保留子集分组排序。
#[derive(Debug)]
pub struct ItemRetainer<T> {
    max_items: usize,
    items: Vec<T>,
    seen: usize,
    omitted_count: usize,
}

impl<T> ItemRetainer<T> {
    /// head 策略：保留前 `max_items` 个单元（0 = 全部省略）。
    pub fn head(max_items: usize) -> Self {
        Self { max_items, items: Vec::new(), seen: 0, omitted_count: 0 }
    }

    /// 送入一个单元。低于上限时保留；否则丢弃并计入省略。调用方持续送入
    /// 全部已观察单元，最终 [`Omitted`] 计数因此精确。
    pub fn push(&mut self, item: T) -> PushDecision {
        self.seen += 1;
        if self.items.len() < self.max_items {
            // 只在上限前到达（items 只增、上限固定），此时尚未丢弃过任何
            // 内容：truncated 恒为 false。
            self.items.push(item);
            return PushDecision { kept: true, truncated: false };
        }
        self.omitted_count += 1;
        PushDecision { kept: false, truncated: true }
    }

    /// 结束并报告保留了什么、省略了什么。
    pub fn finish(self) -> RetainedItems<T> {
        let truncated = self.omitted_count > 0;
        RetainedItems {
            kept: self.items.len(),
            truncated,
            seen: self.seen,
            omitted: if truncated { Omitted::Exact(self.omitted_count) } else { Omitted::None },
            items: self.items,
        }
    }
}

/// 文本留存策略：保留前缀、后缀或两者，按字节计数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextStrategy {
    /// 保留前 `max_bytes` 字节。
    Head { max_bytes: usize },
    /// 保留末 `max_bytes` 字节（需读到流结束）。
    Tail { max_bytes: usize },
    /// 保留稳定的前缀与后缀，省略中间（需读到流结束）。
    HeadTail { head_bytes: usize, tail_bytes: usize },
}

/// [`TextRetainer::finish`] 的结果。返回的 `text` 可直接交给格式化方：
/// retainer 不添加任何工具专属头、退出标记、XML 标签或恢复指引；
/// `omitted_bytes` 按字节计（非字符或行）。每个切口处保留 UTF-8 边界，
/// `text` 绝不携带由切割引入的替换字符。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetainedText {
    pub text: String,
    pub truncated: bool,
    pub omitted_bytes: Omitted,
}

/// 有界化字节流文本，保留前缀、后缀或两者。三种策略共用一个前缀/后缀
/// 累加器：head 只留前缀，tail 只留后缀，headTail 两者都留。按字节而非
/// 字符计数（进程/正文安全）。跨码点的分片可正确处理——[`TextRetainer::finish`]
/// 在每个切口修剪不完整码点。累加器内存至多持有 `prefix_cap + suffix_cap +
/// 一个分片`（滑出窗口的旧后缀分片被丢弃），大流不会无界累积。
#[derive(Debug)]
pub struct TextRetainer {
    prefix_cap: usize,
    suffix_cap: usize,
    prefix_chunks: VecDeque<Vec<u8>>,
    prefix_held: usize,
    suffix_chunks: VecDeque<Vec<u8>>,
    suffix_held: usize,
    total: usize,
}

impl TextRetainer {
    pub fn new(strategy: TextStrategy) -> Self {
        let (prefix_cap, suffix_cap) = match strategy {
            TextStrategy::Head { max_bytes } => (max_bytes, 0),
            TextStrategy::Tail { max_bytes } => (0, max_bytes),
            TextStrategy::HeadTail { head_bytes, tail_bytes } => (head_bytes, tail_bytes),
        };
        Self {
            prefix_cap,
            suffix_cap,
            prefix_chunks: VecDeque::new(),
            prefix_held: 0,
            suffix_chunks: VecDeque::new(),
            suffix_held: 0,
            total: 0,
        }
    }

    /// 送入一个文本分片（按 UTF-8 编码为字节）。便利封装，见 [`Self::push`]。
    pub fn push_str(&mut self, text: &str) -> PushDecision {
        self.push(text.as_bytes())
    }

    /// 送入一个字节分片。前缀字节填满前缀上限后停止；后缀字节滚动，只留
    /// 最后 `suffix_cap` 字节。`kept` 仅当本分片没有任何字节被丢弃时为真。
    pub fn push(&mut self, chunk: &[u8]) -> PushDecision {
        let before = self.total;
        self.total += chunk.len();

        // 前缀：只取到上限为止，本分片其余部分不进前缀。
        let room = self.prefix_cap.saturating_sub(self.prefix_held);
        let take = room.min(chunk.len());
        if take > 0 {
            self.prefix_chunks.push_back(chunk[..take].to_vec());
            self.prefix_held += take;
        }

        // 后缀：整体入队，再整片丢弃完全滑出最后 `suffix_cap` 字节的旧分片
        // （内存有界）。
        if self.suffix_cap > 0 {
            self.suffix_chunks.push_back(chunk.to_vec());
            self.suffix_held += chunk.len();
            while let Some(front_len) = self.suffix_chunks.front().map(Vec::len) {
                if self.suffix_held - front_len >= self.suffix_cap {
                    self.suffix_held -= front_len;
                    self.suffix_chunks.pop_front();
                } else {
                    break;
                }
            }
            // 首分片仍可能持有超出最后 `suffix_cap` 字节的前导字节（单分片
            // 大于窗口时上循环会整体保留）：修剪这些前导字节，使累加器
            // （及 finish 的拼接）保持以 `suffix_cap` 为界。finish 只读最后
            // `suffix_len <= suffix_cap` 字节，故此处不丢任何会被返回的内容。
            if self.suffix_held > self.suffix_cap {
                let excess = self.suffix_held - self.suffix_cap;
                // 不变量：本分支仅在 push 之后可达，deque 必非空。
                if let Some(front) = self.suffix_chunks.front_mut() {
                    front.drain(..excess);
                    self.suffix_held -= excess;
                }
            }
        }

        // 丢弃量与 finish 用同一口径（经 omitted_at）计算，push 与 finish
        // 永不矛盾；逐 push 只需判断本分片是否把总量推过了两侧上限之和。
        let dropped_this_chunk = self.omitted_at(self.total) > self.omitted_at(before);
        PushDecision {
            kept: !dropped_this_chunk,
            truncated: self.omitted_at(self.total) > 0,
        }
    }

    /// 见过 `total` 字节后的省略字节数：`total − kept_prefix − kept_suffix`。
    fn omitted_at(&self, total: usize) -> usize {
        let prefix_len = total.min(self.prefix_cap);
        let suffix_len = total.saturating_sub(prefix_len).min(self.suffix_cap);
        total - prefix_len - suffix_len
    }

    /// 结束：解码保留的前缀与后缀（各自在切口处修剪到 UTF-8 边界），并按
    /// 实际返回的字节报告精确省略数。
    pub fn finish(self) -> RetainedText {
        let prefix_len = self.total.min(self.prefix_cap);
        let suffix_len = self.total.saturating_sub(prefix_len).min(self.suffix_cap);

        let prefix = concat(&self.prefix_chunks);
        let suffix_full = concat(&self.suffix_chunks);
        let suffix = &suffix_full[suffix_full.len() - suffix_len..];

        // 无预算省略时，前缀与后缀是同一条流的相邻切片（prefix_len +
        // suffix_len == total），head|tail 切分是人为的：码点可能跨切分点。
        // 把相邻整体一次解码——分开修剪或解码会破坏跨界码点，尽管没有内容
        // 被丢弃。只有真实省略间隙使两侧成为真切口：各自修剪到 UTF-8 边界
        // 再分开解码，码点绝不跨间隙重建。
        let budget_omitted = self.omitted_at(self.total);
        let (text, omitted) = if budget_omitted > 0 {
            let kept_prefix = trim_trailing_partial_utf8(&prefix);
            let kept_suffix = trim_leading_continuation_utf8(suffix);
            let head = String::from_utf8_lossy(kept_prefix);
            let tail = String::from_utf8_lossy(kept_suffix);
            // 省略数按实际返回的字节计，而非修剪前的预算：边界修剪也会丢弃
            // 不完整码点字节，仅按预算推导的通知会高估保留文本（据此构造的
            // 「Omitted N bytes」就是谎言）。
            (format!("{head}{tail}"), self.total - kept_prefix.len() - kept_suffix.len())
        } else {
            let whole: Vec<u8> = prefix.into_iter().chain(suffix_full).collect();
            (String::from_utf8_lossy(&whole).into_owned(), 0)
        };
        let truncated = omitted > 0;
        RetainedText {
            text,
            truncated,
            omitted_bytes: if truncated { Omitted::Exact(omitted) } else { Omitted::None },
        }
    }
}

/// 把分片拼接为一个连续缓冲（总长度精确）。
fn concat(chunks: &VecDeque<Vec<u8>>) -> Vec<u8> {
    let mut out = Vec::with_capacity(chunks.iter().map(Vec::len).sum());
    for chunk in chunks {
        out.extend_from_slice(chunk);
    }
    out
}

/// 修剪尾部不完整 UTF-8 序列，使前缀切口绝不产生替换字符。沿后随字节
/// （`10xxxxxx`）回退到首字节；若首字节之后跟的字节数少于其声明长度，
/// 序列不完整，修剪之。完整尾部，或过长/过短而不成合法首字节的前导，
/// 原样返回（内部真正的畸形字节留给有损解码替换）。
fn trim_trailing_partial_utf8(bytes: &[u8]) -> &[u8] {
    let mut i = bytes.len() as isize - 1;
    // 后随字节为 0b10xxxxxx；最多回退 3 次（最长序列为 4）。
    while i >= 0 && (bytes[i as usize] & 0xc0) == 0x80 && (bytes.len() as isize - i) <= 3 {
        i -= 1;
    }
    if i < 0 {
        return bytes;
    }
    let lead = bytes[i as usize];
    let expected: usize =
        if lead < 0x80 { 1 } else if lead < 0xe0 { 2 } else if lead < 0xf0 { 3 } else if lead < 0xf8 { 4 } else { 0 };
    // expected 0 → 不是首字节（游离后随字节 / 非法字节）：原样返回。
    if expected == 0 {
        return bytes;
    }
    let i = i as usize;
    if bytes.len() - i < expected {
        &bytes[..i]
    } else {
        bytes
    }
}

/// 修剪前导后随字节（`10xxxxxx`），使后缀切口从首字节/ASCII 字节开始，
/// 而非码点中间。
fn trim_leading_continuation_utf8(bytes: &[u8]) -> &[u8] {
    let mut i = 0;
    while i < bytes.len() && (bytes[i] & 0xc0) == 0x80 {
        i += 1;
    }
    &bytes[i..]
}

#[cfg(test)]
#[path = "retention_tests.rs"]
mod tests;
