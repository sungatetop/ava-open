//! 黑板增量缓存（阶段三，借鉴 dsh durable 事件重放投影思想）。
//!
//! 群聊模型（阶段 3）下黑板**只承载团队消息流**：成员对外发言经 `TeamSendMessage`
//! 落协调日志（`member_message`），成员 transcript 的收尾文本不再自动合成进黑板
//! ——`send_message` 是唯一发布出口，未发布的内容队友看不到（用户决策：不设兜底，
//! 靠系统提示词纪律保证）。
//!
//! 缓存持有 viewer 无关的已合并条目与协调日志消费水位：
//! - **协调条目**：协调日志在内存中 append-only（每 run 加载一次），条数水位
//!   精确，超出水位部分由调用方在 history 锁内映射后合并（无需条目级去重）。
//!
//! 输出（按 ts 稳定排序）供 [`crate::agent_team::scheduler::render_board`] 按观看者
//! 与**每成员未读水位**渲染。

use crate::agent_team::model::TeamMember;
use crate::agent_team::scheduler::parse_mentions;
use crate::agent_team::team_session::TeamSessionEntry;

/// 黑板条目（viewer 无关的中间形态）：`Text` 已是最终黑板行；`Message` 为成员
/// 消息，按观看者渲染（见 scheduler 的 `render_board`）。`target_id` 为 `None`
/// 表示公共消息（全员见全文）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BoardLine {
    Text(String),
    Message {
        sender_id: String,
        sender_name: String,
        target_id: Option<String>,
        target_name: Option<String>,
        content: String,
    },
}

/// 黑板增量缓存：viewer 无关条目 + 协调日志消费水位（随 scheduler 的
/// `TeamRuntime` 生命周期，冷启动首轮全量构建一次，此后增量）。
#[derive(Debug, Default)]
pub(crate) struct BoardCache {
    /// 已合并条目（读出时统一按 ts 稳定排序）。
    entries: Vec<(u64, BoardLine)>,
    /// 协调日志已消费条数。
    coord_mark: usize,
}

impl BoardCache {
    /// 合并协调条目增量（已由调用方在 history 锁内映射）并推进水位。
    pub(crate) fn push_coord(&mut self, lines: Vec<(u64, BoardLine)>, coord_len: usize) {
        self.entries.extend(lines);
        self.coord_mark = coord_len;
    }

    /// 协调日志已消费条数（调用方据此映射增量区间）。
    pub(crate) fn coord_mark(&self) -> usize {
        self.coord_mark
    }

    /// 快照：合并条目按 ts 稳定排序后克隆返回。
    pub(crate) fn snapshot(&self) -> Vec<(u64, BoardLine)> {
        let mut board = self.entries.clone();
        board.sort_by_key(|(ts, _)| *ts);
        board
    }
}

/// 协调日志条目 → 黑板行：system（含 mention 定向提示）、team_action、
/// member_message（保留结构化形态，渲染时按 viewer 过滤）、team_deliverables
///（交付宣告，全员公共事实）；旧抄录 kind 不进黑板。
pub(crate) fn coord_board_line(
    entry: &TeamSessionEntry,
    members: &[TeamMember],
) -> Option<BoardLine> {
    match entry.kind.as_str() {
        // `god_input` 为旧版用户消息通道（成员化后不再产生），保留映射以兼容
        // 既有团队数据：旧条目仍以系统提示行进入黑板，含 mention 时追加定向提示。
        "god_input" => {
            let mentioned = parse_mentions(&entry.text, members);
            let text = if mentioned.is_empty() {
                entry.text.clone()
            } else {
                let names = mentioned
                    .iter()
                    .map(|(_, name)| name.as_str())
                    .collect::<Vec<_>>()
                    .join("、");
                format!(
                    "{}\n（定向提及：{names} —— 被提及成员请优先回应）",
                    entry.text
                )
            };
            Some(BoardLine::Text(format!("[系统提示]:\n{text}")))
        }
        "system" => Some(BoardLine::Text(format!("[系统提示]:\n{}", entry.text))),
        "team_action" => {
            let who = entry.name.as_deref().unwrap_or("成员");
            Some(BoardLine::Text(format!("[团队动作] {who}：{}", entry.text)))
        }
        // 成员交付宣告（Present 成功中继）：公共事实进黑板，队友与负责人在
        // 下一轮输入中感知交付物坐标（负责人收尾汇总、上下游协作依据）。
        "team_deliverables" => Some(BoardLine::Text(format!(
            "[交付宣告] {}：{}",
            entry.name.as_deref().unwrap_or("成员"),
            deliverables_summary(&entry.text)
        ))),
        "member_message" => {
            let sender_id = entry.member_id.clone().unwrap_or_default();
            // 人类用户消息（成员化）：与成员消息同构落流，黑板渲染为「用户消息」，
            // 含 mention 时追加定向提示（引导被提及成员优先回应）。
            if sender_id == crate::agent_team::team_session::USER_MEMBER_ID {
                let mentioned = parse_mentions(&entry.text, members);
                let text = if mentioned.is_empty() {
                    entry.text.clone()
                } else {
                    let names = mentioned
                        .iter()
                        .map(|(_, name)| name.as_str())
                        .collect::<Vec<_>>()
                        .join("、");
                    format!(
                        "{}\n（定向提及：{names} —— 被提及成员请优先回应）",
                        entry.text
                    )
                };
                return Some(BoardLine::Message {
                    sender_id,
                    sender_name: entry.name.clone().unwrap_or_else(|| {
                        crate::agent_team::team_session::USER_MEMBER_NAME.into()
                    }),
                    target_id: None,
                    target_name: None,
                    content: text,
                });
            }
            Some(BoardLine::Message {
                sender_id,
                sender_name: entry.name.clone().unwrap_or_else(|| "成员".into()),
                target_id: entry.target_id.clone(),
                target_name: entry.target_name.clone(),
                content: entry.text.clone(),
            })
        }
        _ => None,
    }
}

/// 交付宣告载荷 → 黑板摘要：`交付 2 个文件：report.md（分析报告）、data.json`。
///
/// `text` 为 JSON 载荷 `{ files: [{path, display, description}] }`；解析失败或
/// files 为空时回退原文（异常载荷不丢宣告事实）。黑板渲染用 `display`（相对
/// 路径）而非 `path`（绝对路径，冗长且含机器相关前缀）。
fn deliverables_summary(text: &str) -> String {
    let Ok(payload) = serde_json::from_str::<serde_json::Value>(text) else {
        return text.to_string();
    };
    let Some(files) = payload
        .get("files")
        .and_then(serde_json::Value::as_array)
        .filter(|f| !f.is_empty())
    else {
        return text.to_string();
    };
    let items = files
        .iter()
        .map(|f| {
            let display = f
                .get("display")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let desc = f
                .get("description")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match (display, desc) {
                (Some(d), Some(desc)) => format!("{d}（{desc}）"),
                (Some(d), None) => d.to_string(),
                (None, _) => f
                    .get("path")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("?")
                    .to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join("、");
    format!("交付 {} 个文件：{items}", files.len())
}

#[cfg(test)]
#[path = "board_cache_tests.rs"]
mod tests;
