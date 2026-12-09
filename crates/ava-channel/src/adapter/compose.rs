//! 流式卡片文本组合原语（渠道无关，飞书 / 钉钉共用）。
//!
//! 语义（思考前缀引用块 + 工具状态行）：
//!
//! ```text
//! > 💭 **Thinking**
//! > <thinking 第 1 行>
//! > <thinking 第 2 行>
//!
//! ---
//!
//! <正文>
//!
//! 🧩 <工具名>: <参数摘要>
//! ```
//!
//! - thinking 与正文都非空时用 `\n\n---\n\n` 分隔；
//! - 仅 thinking 时只显示 blockquote；
//! - 仅正文时原样返回；
//! - 空行也加 `> ` 前缀（每行 `> {line}`）；
//! - 工具状态行为**单行替换式**：开始
//!   `{emoji} {tool}: {detail}`，完成回落 `{emoji} {tool}`（无 ✅ 标记，
//!   完成停留至下一工具事件替换）；最终态（finish）不保留状态行。
//!
//! 全部为纯函数（直接单测）；卡片状态机与 HTTP 由各渠道模块自理
//! （飞书单文本组合、钉钉独立模板变量分区）。

use serde_json::Value;

use super::truncate_utf8;

/// blockquote 首行标题。
const THINKING_HEADER: &str = "> 💭 **Thinking**";

/// 组合思考、正文与工具状态行为卡片文本。
///
/// 规则见模块文档；thinking 为空时等价于正文原样；状态行以 `\n\n`
/// 追加在末尾（base 为空时裸状态行；空状态行不产生尾随分隔）。
pub(super) fn compose_card_text(thinking: &str, answer: &str, status_line: Option<&str>) -> String {
    let base = if thinking.is_empty() {
        answer.to_string()
    } else {
        let mut block = String::from(THINKING_HEADER);
        for line in thinking.lines() {
            block.push_str("\n> ");
            block.push_str(line);
        }
        if answer.is_empty() {
            block
        } else {
            format!("{block}\n\n---\n\n{answer}")
        }
    };
    match status_line.filter(|s| !s.is_empty()) {
        Some(status) if base.is_empty() => status.to_string(),
        Some(status) => format!("{base}\n\n{status}"),
        None => base,
    }
}

/// 工具状态行 detail 的字节上限（进度行 ~120 字符预算）。
const TOOL_DETAIL_MAX_BYTES: usize = 120;

/// 工具参数摘要的优先键序（常见标识键
/// 优先，对象无匹配键时回落整串紧凑截断）。
const TOOL_DETAIL_KEYS: &[&str] = &[
    "command",
    "path",
    "file_path",
    "url",
    "target_url",
    "targetUrl",
    "query",
    "pattern",
    "glob",
    "name",
    "target",
    "to",
    "id",
    "message",
    "content",
];

/// 工具名 → emoji（按子串
/// 类别归一：工具名集合跨渠道异构，精确名匹配不可行）。匹配顺序
/// 敏感：read/write/edit 先于宽泛的 file 类别，fetch/search 先于 web，
/// message 先于 send。fallback 🧩。
pub(super) fn tool_emoji(tool_name: &str) -> &'static str {
    let name = tool_name.to_ascii_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| name.contains(n));
    if name.contains("process") {
        "🧰"
    } else if name.contains("terminal") {
        "⌨️"
    } else if has(&["bash", "exec", "shell", "command"]) {
        "🛠️"
    } else if has(&["memory", "knowledge"]) {
        "🧠"
    } else if has(&["search", "grep", "find", "query"]) {
        "🔎"
    } else if name.contains("fetch") {
        "📄"
    } else if has(&["browser", "web", "http", "url", "api"]) {
        "🌐"
    } else if name.starts_with("read") {
        "📖"
    } else if name.starts_with("write") {
        "✍️"
    } else if name.contains("patch") {
        "🩹"
    } else if name.starts_with("edit") {
        "📝"
    } else if has(&["image", "canvas", "draw"]) {
        "🖼️"
    } else if has(&["attach", "upload"]) {
        "📎"
    } else if name.contains("message") {
        "✉️"
    } else if name.contains("send") {
        "📨"
    } else if has(&["chat", "mail"]) {
        "💬"
    } else if has(&["file", "dir", "folder"]) {
        "🗂️"
    } else if has(&["todo", "plan", "task"]) {
        "📋"
    } else {
        "🧩"
    }
}

/// 从工具参数紧凑 JSON 提取 detail 摘要：[`TOOL_DETAIL_KEYS`] 中首个非空
/// 字符串值优先；对象无匹配键回落整串紧凑截断；JSON 字符串取值；其余
/// （含解析失败）原样截断；`null`/空对象/空串返回 `None`。均按 UTF-8
/// 边界截断至 [`TOOL_DETAIL_MAX_BYTES`]。
pub(super) fn tool_detail(args: Option<&str>) -> Option<String> {
    let trimmed = args?.trim();
    if trimmed.is_empty() || trimmed == "null" || trimmed == "{}" {
        return None;
    }
    let parsed: Option<Value> = serde_json::from_str(trimmed).ok();
    let detail = match parsed {
        Some(Value::Object(map)) => TOOL_DETAIL_KEYS
            .iter()
            .find_map(|key| {
                map.get(*key)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            })
            .map_or_else(|| trimmed.to_string(), str::to_string),
        Some(Value::String(s)) => s,
        _ => trimmed.to_string(),
    };
    Some(truncate_utf8(&detail, TOOL_DETAIL_MAX_BYTES))
}

/// 组装工具状态行（`{emoji} {label}: {detail}`；无 detail
/// 时裸 `{emoji} {label}`，即完成停留形态）。
pub(super) fn tool_status_line(tool_name: &str, args: Option<&str>) -> String {
    let emoji = tool_emoji(tool_name);
    match tool_detail(args) {
        Some(detail) => format!("{emoji} {tool_name}: {detail}"),
        None => format!("{emoji} {tool_name}"),
    }
}

/// 流式中间态的思考区块显示预算（字节）：超出即截断，为正文增量保留
/// 卡片预算（[`super::STREAM_CARD_MAX_TEXT`]）。
const THINKING_DISPLAY_MAX_BYTES: usize = 1_200;

/// 流式中间态的思考显示文本：全量 thinking 超预算时仅保留尾部完整行
/// （最新思考）并加省略前缀；仅思考为过程展示，最终态不含 thinking。
pub(super) fn thinking_display(thinking: &str) -> String {
    if thinking.len() <= THINKING_DISPLAY_MAX_BYTES {
        return thinking.to_string();
    }
    let mut kept: Vec<&str> = Vec::new();
    let mut used = 0usize;
    for line in thinking.lines().rev() {
        let cost = line.len() + usize::from(!kept.is_empty());
        if used + cost > THINKING_DISPLAY_MAX_BYTES {
            break;
        }
        kept.push(line);
        used += cost;
    }
    if kept.is_empty() {
        // 单行超限：硬切保尾（UTF-8 边界安全）。
        let start = {
            let mut idx = thinking.len() - THINKING_DISPLAY_MAX_BYTES;
            while idx < thinking.len() && !thinking.is_char_boundary(idx) {
                idx += 1;
            }
            idx
        };
        return format!("…{}", &thinking[start..]);
    }
    kept.reverse();
    format!("…{}", kept.join("\n"))
}

#[cfg(test)]
#[path = "compose_tests.rs"]
mod tests;
