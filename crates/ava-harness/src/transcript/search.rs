//! 会话历史检索（设计 `docs/ava-memory/design/ava-memory-prompt-alignment-dsh.md` §3.3，
//! 对齐 dsh `session-query` 最小集）：跨会话全文搜索 + 命中上下文窗口读取。
//!
//! - **授权边界**：仅 `SessionStore.store_dir`（当前 workspace 派生的
//!   `projects/<hash>` 目录）顶层 `<sessionId>.jsonl`，其他 workspace 的会话
//!   结构性不可见；`read_window` 对 `session_id` 做文件名安全校验防拼接逃逸。
//! - **匹配语义**：逐行解析 user/assistant 消息文本（meta 注入条目与
//!   thinking/tool 块不参与），大小写不敏感子串匹配；每个会话取首个命中
//!   （确定性「最强匹配」，对齐 dsh 每会话单命中呈现）。
//! - **缺省上限**：100 条 / 30s 协作式截止（对齐 dsh `DEFAULT_MAX_SEARCH_RESULTS`
//!   / `DEFAULT_SEARCH_TIMEOUT_MS`）；截止时返回已收集结果并置 `truncated`。

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::time::Instant;

use super::{
    TranscriptBlock, TranscriptError, TranscriptItem, TranscriptRole, SessionStore,
    validate_session_id,
};

/// 每次搜索返回的最大命中数缺省（对齐 dsh）。
pub const DEFAULT_MAX_SEARCH_RESULTS: usize = 100;
/// 搜索协作式截止时长缺省，毫秒（对齐 dsh）。
pub const DEFAULT_SEARCH_TIMEOUT_MS: u64 = 30_000;

/// 命中片段在匹配词前后各保留的字符数。
const SNIPPET_CONTEXT_CHARS: usize = 80;

/// 一条检索命中。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSearchHit {
    /// 命中会话 id。
    pub session_id: String,
    /// 命中 item 在会话 JSONL 内的行序号（0 起，按物理行计，与
    /// [`SessionStore::read_window`] 的 `seq` 同一口径）。
    pub seq: usize,
    /// 命中文本片段（含匹配词，前后各约 80 字符，截断处以 `…` 标记）。
    pub snippet: String,
}

/// 搜索结果集：命中列表 + 是否因上限/截止被截断。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSearchResults {
    pub hits: Vec<SessionSearchHit>,
    /// 结果集不完整（达到上限或搜索截止）；提示模型收窄查询。
    pub truncated: bool,
}

/// 单文件扫描结局。
enum ScanOutcome {
    /// 命中：`(行序号, 片段)`。
    Hit(usize, String),
    /// 扫描完整文件无匹配。
    NoMatch,
    /// 截止时间到，扫描中断（结果可能不完整）。
    Deadline,
}

impl SessionStore {
    /// 跨会话全文搜索（语义见模块文档）。
    ///
    /// `exclude_session`：调用方会话 id（当前会话已在上下文内，跳过不返回，
    /// 对齐 dsh 排除 caller）；`deadline` 传 `Instant::now() + 超时`。
    pub fn search_sessions(
        &self,
        query: &str,
        max_results: usize,
        deadline: Instant,
        exclude_session: Option<&str>,
    ) -> Result<SessionSearchResults, TranscriptError> {
        let lowered_needle = normalize_query(query)?.to_lowercase();
        let mut hits = Vec::new();
        let mut truncated = false;
        if max_results == 0 {
            return Ok(SessionSearchResults { hits, truncated });
        }
        for session_id in self.list_ids()? {
            if Some(session_id.as_str()) == exclude_session {
                continue;
            }
            if hits.len() >= max_results {
                truncated = true;
                break;
            }
            if Instant::now() >= deadline {
                truncated = true;
                break;
            }
            let path = self.store_dir.join(format!("{session_id}.jsonl"));
            match scan_session_file(&path, &lowered_needle, deadline) {
                ScanOutcome::Hit(seq, snippet) => hits.push(SessionSearchHit {
                    session_id,
                    seq,
                    snippet,
                }),
                ScanOutcome::Deadline => {
                    truncated = true;
                    break;
                }
                ScanOutcome::NoMatch => {}
            }
        }
        Ok(SessionSearchResults { hits, truncated })
    }

    /// 读取会话内以行序号 `seq` 为中心、前 `before` 后 `after` 条的上下文窗口
    /// （含端点，按物理行序；空行/坏行跳过但计入序号，与 [`Self::search_sessions`]
    /// 的 `seq` 口径一致）。`seq` 越界（文件中不存在该行序号的 item）报错。
    pub fn read_window(
        &self,
        session_id: &str,
        seq: usize,
        before: usize,
        after: usize,
    ) -> Result<Vec<(usize, TranscriptItem)>, TranscriptError> {
        validate_session_id(session_id)?;
        let path = self.store_dir.join(format!("{session_id}.jsonl"));
        let file = File::open(&path).map_err(TranscriptError::Io)?;
        let window_start = seq.saturating_sub(before);
        let window_end = seq.saturating_add(after);
        let mut window = Vec::new();
        let mut target_seen = false;
        for (idx, line) in BufReader::new(file).lines().enumerate() {
            if idx > window_end {
                break;
            }
            let line = line.map_err(TranscriptError::Io)?;
            let trimmed = line.trim();
            if trimmed.is_empty() || idx < window_start {
                continue;
            }
            let Ok(item) = serde_json::from_str::<TranscriptItem>(trimmed) else {
                continue;
            };
            if idx == seq {
                target_seen = true;
            }
            window.push((idx, item));
        }
        if !target_seen {
            return Err(TranscriptError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("session {session_id} has no item at seq {seq}"),
            )));
        }
        Ok(window)
    }
}

/// 查询归一化（对齐 dsh `normalizeQuery`）：折叠连续空白，拒绝全空白与 NUL。
fn normalize_query(query: &str) -> Result<String, TranscriptError> {
    if query.contains('\0') {
        return Err(invalid_query("session-search query must not contain NUL"));
    }
    let collapsed = query.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return Err(invalid_query(
            "session-search query must contain non-whitespace text",
        ));
    }
    Ok(collapsed)
}

fn invalid_query(message: &str) -> TranscriptError {
    TranscriptError::Io(std::io::Error::new(std::io::ErrorKind::InvalidInput, message))
}

/// 扫描单个会话文件，返回首个命中（无 [`ScanOutcome::Deadline`] 早退）。
fn scan_session_file(path: &std::path::Path, lowered_needle: &str, deadline: Instant) -> ScanOutcome {
    let Ok(file) = File::open(path) else {
        // 会话可能刚被清理（GC/fork 搬移），按无匹配处理而非中断整个搜索。
        return ScanOutcome::NoMatch;
    };
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    let mut seq = 0usize;
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return ScanOutcome::NoMatch,
            Ok(_) => {}
            Err(_) => return ScanOutcome::NoMatch,
        }
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            if let Some(text) = serde_json::from_str::<TranscriptItem>(trimmed)
                .ok()
                .as_ref()
                .and_then(searchable_text)
            {
                let lowered = text.to_lowercase();
                if let Some(pos) = lowered.find(lowered_needle) {
                    return ScanOutcome::Hit(seq, snippet_around(&text, pos, lowered_needle.len()));
                }
            }
        }
        if Instant::now() >= deadline {
            return ScanOutcome::Deadline;
        }
        seq += 1;
    }
}

/// 提取可搜索的消息文本：user/assistant 角色、非 meta 注入条目、拼接 Text 块。
fn searchable_text(item: &TranscriptItem) -> Option<String> {
    if item.is_meta == Some(true) {
        return None;
    }
    let msg = item.message.as_ref()?;
    match msg.role {
        TranscriptRole::User | TranscriptRole::Assistant => {}
        TranscriptRole::Tool | TranscriptRole::Notice => return None,
    }
    let mut text = String::new();
    for block in &msg.content {
        if let TranscriptBlock::Text { text: part } = block {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(part);
        }
    }
    if text.is_empty() { None } else { Some(text) }
}

/// 从原始文本截取含匹配词的片段：匹配位置前后各 [`SNIPPET_CONTEXT_CHARS`]
/// 字符，按字符边界对齐，截断处以 `…` 标记。
fn snippet_around(text: &str, match_start: usize, match_len: usize) -> String {
    let start = floor_char_boundary(text, match_start.saturating_sub(SNIPPET_CONTEXT_CHARS));
    let end = ceil_char_boundary(
        text,
        (match_start + match_len + SNIPPET_CONTEXT_CHARS).min(text.len()),
    );
    let mut snippet = String::new();
    if start > 0 {
        snippet.push('…');
    }
    snippet.push_str(&text[start..end]);
    if end < text.len() {
        snippet.push('…');
    }
    snippet
}

fn floor_char_boundary(s: &str, mut i: usize) -> usize {
    if i >= s.len() {
        return s.len();
    }
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_char_boundary(s: &str, mut i: usize) -> usize {
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;
