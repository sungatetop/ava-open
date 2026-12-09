//! 动态提示词 `{a|b|c}` 语法处理。
//!
//! 字符级扫描：先剥离 `/*...*/` 与
//! `//...` 注释，再解析顶层 `{a|b|...}` 组（嵌套递归、`\{` `\}` `\|` 转义）。
//!
//! **已知偏差**：Python 在每组选项中 `random.choice` 随机取一项；本实现为
//! 保证转换确定性固定取第一项（ava 转换器要求同输入同输出，随机种子注
//! 入属后续独立扩展）。
//!
//! **防御性偏差**：Python 侧过深嵌套会抛 `RecursionError` 并被逐节点
//! try/except 吞掉（丢弃该节点）；Rust 递归过深会直接栈溢出无法捕获，
//! 故设 200 层解析深度上限，超限原样返回剩余文本。

/// 注释剥离后进入组解析的递归深度上限（防栈溢出；正常文本深度 ≤ 个位数）。
const MAX_RESOLVE_DEPTH: usize = 200;

/// 处理动态提示词：剥离注释 + 解析 `{a|b|c}` 组。
pub(super) fn process_dynamic_prompt(value: &str) -> String {
    resolve_dynamic_prompt(&strip_comments(value), 0)
}

/// 剥离 C 风格注释，对应正则 `/\*[\s\S]*?\*/|//.*`：
///
/// * `/*...*/` 非贪婪匹配到最近的 `*/`；未闭合时正则无匹配、原文保留
///   （实现为只输出 `/` 并前进，后续字符照常参与扫描）；
/// * `//...` 剥到行尾（不含换行符本身）。
fn strip_comments(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            match find_sub(bytes, b"*/", i + 2) {
                Some(end) => i = end + 2,
                None => {
                    out.push(b'/');
                    i += 1;
                }
            }
        } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 解析转义与组（嵌套递归）。
fn resolve_dynamic_prompt(value: &str, depth: usize) -> String {
    if depth > MAX_RESOLVE_DEPTH {
        return value.to_string();
    }
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let ch = bytes[i];
        i += 1;
        if ch == b'\\' && i < bytes.len() {
            // 保留转义标记，交由末尾的 unescape 还原字面字符。
            out.push(ch);
            out.push(bytes[i]);
            i += 1;
        } else if ch == b'{' {
            let (chosen, next) = parse_dynamic_prompt_block(bytes, i);
            i = next;
            out.extend_from_slice(resolve_dynamic_prompt(&chosen, depth + 1).as_bytes());
        } else {
            out.push(ch);
        }
    }
    unescape(&String::from_utf8_lossy(&out))
}

/// 解析 `{a|b|...}` 组，返回 `(选定项, 新索引)`；索引越过闭 `}`（或字符串末尾）。
/// 选定项固定取第一项（确定性偏差，见模块文档）。
fn parse_dynamic_prompt_block(bytes: &[u8], start: usize) -> (String, usize) {
    let mut options: Vec<Vec<u8>> = Vec::new();
    let mut choice: Vec<u8> = Vec::new();
    let mut depth = 0usize;
    let mut i = start;
    while i < bytes.len() {
        let ch = bytes[i];
        i += 1;
        if ch == b'\\' && i < bytes.len() {
            choice.push(ch);
            choice.push(bytes[i]);
            i += 1;
        } else if ch == b'{' {
            depth += 1;
            choice.push(ch);
        } else if ch == b'}' {
            if depth == 0 {
                break;
            }
            depth -= 1;
            choice.push(ch);
        } else if ch == b'|' && depth == 0 {
            options.push(std::mem::take(&mut choice));
        } else {
            choice.push(ch);
        }
    }
    options.push(choice);
    // Python 为 random.choice；此处取第一项保证确定性。
    let chosen = options.into_iter().next().unwrap_or_default();
    (String::from_utf8_lossy(&chosen).into_owned(), i)
}

/// 还原 `\{` `\}` `\|` 的字面字符（其余 `\x` 保持原样）。
fn unescape(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() && matches!(bytes[i + 1], b'{' | b'}' | b'|') {
            out.push(bytes[i + 1]);
            i += 2;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 在 `bytes[from..]` 中查找子串 `needle` 的绝对偏移。
fn find_sub(bytes: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= bytes.len() {
        return None;
    }
    bytes[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

#[cfg(test)]
#[path = "prompt_tests.rs"]
mod tests;
