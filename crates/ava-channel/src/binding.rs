//! 会话绑定与鉴权：把「外部会话键 ↔ ava 会话」的映射持久化，并提供
//! 发送者白名单与群聊 @ 提及的过滤判定。
//!
//! 本模块是纯数据 + 纯函数，不依赖引擎/会话，便于单元测试。
//! 持久化文件路径由上层（ava-server）注入，默认放渠道数据目录。

use std::collections::HashMap;
use std::path::PathBuf;

/// 会话绑定映射：`external_conversation_id(会话键) → ava session_id`。
///
/// 持久化到 JSON 文件，避免每次按标题 O(n) 搜索会话。
#[derive(Debug, Clone, Default)]
pub struct SessionBinding {
    path: PathBuf,
    map: HashMap<String, String>,
}

impl SessionBinding {
    /// 从指定路径加载绑定映射（文件不存在则返回空映射）。
    pub fn load(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let map = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<HashMap<String, String>>(&s).ok())
            .unwrap_or_default();
        Self { path, map }
    }

    /// 查询外部会话键对应的 ava 会话 ID。
    pub fn get(&self, session_key: &str) -> Option<&str> {
        self.map.get(session_key).map(String::as_str)
    }

    /// 反查：ava 会话 ID 对应的外部会话键（重启恢复渠道会话工具面用）。
    ///
    /// 绑定关系常态为 1:1（每会话键最多绑定一个会话）；多键命中同一会话时
    /// 返回任意一个（HashMap 迭代序不定，恢复语义不受影响）。
    pub fn key_for_session(&self, session_id: &str) -> Option<&str> {
        self.map
            .iter()
            .find(|(_, v)| v.as_str() == session_id)
            .map(|(k, _)| k.as_str())
    }

    /// 建立（或更新）绑定并落盘。
    pub fn bind(&mut self, session_key: &str, session_id: &str) {
        self.map
            .insert(session_key.to_string(), session_id.to_string());
        self.save();
    }

    /// 解除绑定并落盘。
    pub fn unbind(&mut self, session_key: &str) {
        self.map.remove(session_key);
        self.save();
    }

    /// 落盘（静默失败：绑定映射非关键数据）。
    fn save(&self) {
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let json = serde_json::to_string_pretty(&self.map).unwrap_or_default();
        let _ = std::fs::write(&self.path, json);
    }
}

/// 过滤结果：决定一条入站消息是否触发响应，以及如何处理内容。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterDecision {
    /// 应处理（通过鉴权与 @ 提及判定）。
    Process,
    /// 应忽略（未通过鉴权或未 @ 机器人）。
    Ignore,
}

/// 判定发送者是否在白名单内。
///
/// - `allowlist` 为空 → 允许所有；
/// - 否则仅允许列表内的 sender id。
pub fn is_allowed(sender_id: &str, allowlist: &[String]) -> bool {
    allowlist.is_empty() || allowlist.iter().any(|a| a == sender_id)
}

/// 判定群聊消息是否触发响应。
///
/// 规则（`require_mention` 为 false 时恒为 `Process`）：
/// - 单聊（`is_group == false`）→ 直接处理；
/// - 群聊：
///   - 命中 `command_prefix`（如 `!` / `/` 开头）→ 处理；
///   - 否则要求内容包含 `@机器人`（`bot_mentions`）→ 处理；
///   - 否则忽略。
pub fn should_process_in_group(
    is_group: bool,
    content: &str,
    bot_mentions: &[String],
    require_mention: bool,
    command_prefix: Option<&str>,
) -> FilterDecision {
    if !is_group || !require_mention {
        return FilterDecision::Process;
    }
    let content = content.trim_start();
    if let Some(prefix) = command_prefix {
        if !prefix.is_empty() && content.starts_with(prefix) {
            return FilterDecision::Process;
        }
    }
    if !bot_mentions.is_empty() && bot_mentions.iter().any(|m| content.contains(m.as_str())) {
        return FilterDecision::Process;
    }
    FilterDecision::Ignore
}

/// 从入站消息原始 payload 中提取「@ 机器人」的提及文本。
///
/// 平台差异：
/// - 飞书：`event.message.mentions[].key`（`@_user_1` 等）。
/// - 钉钉：`data.text.content` 内含 `@xxx` 文本。
/// - 微信：单聊为主，群聊提及需适配器提供，暂返回空。
pub fn extract_bot_mentions(channel: &str, raw: &serde_json::Value) -> Vec<String> {
    let mut out = Vec::new();
    match channel {
        "feishu" => {
            if let Some(mentions) = raw
                .pointer("/event/message/mentions")
                .and_then(|m| m.as_array())
            {
                for m in mentions {
                    if let Some(key) = m["key"].as_str() {
                        out.push(key.to_string());
                    }
                    if let Some(name) = m["name"].as_str() {
                        out.push(name.to_string());
                    }
                }
            }
        }
        "dingtalk" => {
            let data_str = raw.pointer("/data").and_then(|d| d.as_str());
            if let Some(data_str) = data_str {
                if let Ok(data) = serde_json::from_str::<serde_json::Value>(data_str) {
                    if let Some(content) = data["text"]["content"].as_str() {
                        // 提取形如 `@张三 ` 的提及。
                        for token in content.split_whitespace() {
                            if token.starts_with('@') {
                                out.push(token.to_string());
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
    out
}

/// 解析出的斜杠命令（如 `/new@bot args`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelCommand {
    /// 命令名（小写，不含 `/` 与传输层 `@bot` 后缀）。
    pub name: String,
    /// 参数（原样保留，不含前导空白）。
    pub args: String,
}

/// 归一化斜杠命令文本。
///
/// - 剥去传输层 `@bot` 后缀（Telegram/Discord 移交流转产物，不属于命令名）；
/// - 命令名一律小写（跨渠道大小写不敏感）；
/// - 参数原样保留；
/// - 非命令文本（不以 `/` 开头）原样返回。
pub fn normalize_command_text(text: &str) -> String {
    let stripped = text.trim();
    if !stripped.starts_with('/') {
        return stripped.to_string();
    }
    let (head, rest) = match stripped.split_once(char::is_whitespace) {
        Some((h, r)) => (h, Some(r.trim_start())),
        None => (stripped, None),
    };
    let head = match head.rsplit_once('@') {
        Some((cmd, suffix)) if is_valid_bot_suffix(suffix) => cmd,
        _ => head,
    };
    match rest {
        Some(rest) => format!("{} {}", head.to_lowercase(), rest),
        None => head.to_lowercase(),
    }
}

/// 判定 `@` 后片段是否为合法机器人后缀（字母数字下划线，非空）。
fn is_valid_bot_suffix(suffix: &str) -> bool {
    !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// 剥离正文首部的 @提及占位符（群聊斜杠命令解析前置步骤）。
///
/// 飞书群聊正文形如 `@_user_1 /new`：提及占位符 + 命令。按 `bot_mentions`
/// 中以 `@` 开头的提及（占位符 `@_user_N` / 钉钉 `@姓名`）循环剥离首部
/// token，使 [`parse_command`] 能识别真正的斜杠命令。仅剥离 `@` 开头的
/// 提及（姓名映射行走 `mention_notes`，避免误伤以普通词开头的正文），
/// 且要求提及后随空白或结尾（防 `@_user_1` 误吞 `@_user_10` 前缀）。
pub fn strip_leading_mentions(content: &str, mentions: &[String]) -> String {
    let mut text = content.trim_start();
    loop {
        let mut stripped = false;
        for m in mentions.iter().filter(|m| m.starts_with('@') && !m.is_empty()) {
            let Some(rest) = text.strip_prefix(m.as_str()) else {
                continue;
            };
            if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                text = rest.trim_start();
                stripped = true;
                break;
            }
        }
        if !stripped {
            return text.to_string();
        }
    }
}

/// 解析 `/name[@bot] [args...]` 形式的斜杠命令。
///
/// - 内容不以 `/` 开头 → `None`（普通消息）；
/// - 以 `/` 开头但命令名为空（如 `/`、`/ @x`）→ `None`，由上层视为未知命令兜底。
#[inline]
pub fn parse_command(content: &str) -> Option<ChannelCommand> {
    let normalized = normalize_command_text(content);
    let stripped = normalized.trim_start();
    if !stripped.starts_with('/') {
        return None;
    }
    let body = &stripped[1..];
    let (name, args) = match body.split_once(char::is_whitespace) {
        Some((name, rest)) => (name, rest.trim_start().to_string()),
        None => (body, String::new()),
    };
    if name.is_empty() || name.starts_with('@') {
        return None;
    }
    Some(ChannelCommand {
        name: name.to_string(),
        args,
    })
}

#[cfg(test)]
#[path = "binding_tests.rs"]
mod tests;
