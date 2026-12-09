//! 黑板构建（团队消息流）与按观看者 + 未读水位渲染；mention token 解析。

use crate::agent_team::board_cache::{coord_board_line, BoardLine};
use crate::agent_team::model::TeamMember;

use super::*;

impl TeamRuntime {
    /// 构建本轮黑板条目（viewer 无关）：协调日志（团队消息流）按条数水位增量映射。
    ///
    /// 群聊模型（阶段 3）：黑板**只承载团队消息流**——成员对外发言经
    /// `TeamSendMessage` 落协调日志，成员 transcript 的收尾文本不再自动合成进黑板
    /// （`send_message` 是唯一发布出口，未发布的内容队友看不到）。
    pub(crate) async fn build_board(
        &self,
        team: &TeamDef,
        history: &Arc<tokio::sync::Mutex<TeamSession>>,
    ) -> Vec<(u64, BoardLine)> {
        // 协调条目增量：持 history 锁把超出水位的条目映射为黑板行（无 I/O，
        // 映射完即释放；协调日志内存 append-only，条数水位精确）。
        let (coord_new, coord_len) = {
            let h = history.lock().await;
            let mark = match self.board_cache.lock() {
                Ok(cache) => cache.coord_mark(),
                Err(poisoned) => poisoned.into_inner().coord_mark(),
            };
            let start = mark.min(h.entries().len());
            let new = h.entries()[start..]
                .iter()
                .filter_map(|entry| {
                    coord_board_line(entry, &team.members).map(|line| (entry.ts, line))
                })
                .collect();
            (new, h.entries().len())
        };
        let cache = Arc::clone(&self.board_cache);
        let joined = tokio::task::spawn_blocking(move || {
            let mut guard = match cache.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.push_coord(coord_new, coord_len);
            guard.snapshot()
        })
        .await;
        match joined {
            Ok(board) => board,
            Err(e) => {
                tracing::warn!(team = %self.team_id, error = %e, "黑板增量摄取失败");
                Vec::new()
            }
        }
    }

    /// 构造某成员本轮输入（串行分支复用）：按该成员**未读水位**渲染团队消息流。
    ///
    /// 返回 `(输入文本, 本轮黑板快照)`：水位推进由调用方在回合**成功收束**后执行
    /// （失败回合不消费未读，消息留在流里，下次被调度时仍可见）。
    pub(crate) async fn format_input(
        &self,
        team: &TeamDef,
        history: &Arc<tokio::sync::Mutex<TeamSession>>,
        viewer: &str,
    ) -> (String, Vec<(u64, BoardLine)>) {
        let board = self.build_board(team, history).await;
        let since = self.view_mark(viewer);
        let out = render_board(&team.topic, &board, viewer, since);
        (out, board)
    }
}

/// 黑板滑动窗口：单轮最多重放最近 N 条未读条目全文，更早的折叠为一行摘要。
///
/// 未读增量已大幅压缩输入（不再每轮全量重放），窗口作为单轮上限兜底：成员长时间
/// 未参与时未读可能积压，超出部分折叠并提示用 `TeamMessageRead` 检索。
const BOARD_WINDOW_ENTRIES: usize = 40;

/// 按观看者 + 未读水位渲染黑板（纯函数，可测）。
///
/// - **未读增量**（阶段 2）：只渲染 `ts > since_ts` 的条目；更早的已读条目折叠为
///   一行摘要（提示用 `TeamMessageRead` 检索）。
/// - **可见性**：公共消息全员见全文；定向消息 target 见全文、sender 见回执、
///   其余成员只见一行「信封」摘要（谁给谁发了消息，不含正文）。
/// - **窗口**：单轮最多渲染最近 [`BOARD_WINDOW_ENTRIES`] 条未读，超出折叠。
pub(crate) fn render_board(
    topic: &str,
    board: &[(u64, BoardLine)],
    viewer: &str,
    since_ts: u64,
) -> String {
    let mut out = format!("团队主题：{topic}\n\n");
    let unread_start = board.partition_point(|(ts, _)| *ts <= since_ts);
    if unread_start > 0 {
        out.push_str(&format!(
            "[历史摘要] 更早的 {unread_start} 条团队消息已读（超出本轮未读窗口）。\
             需要回查时用 TeamMessageRead 按成员/轮次/条数检索。\n\n"
        ));
    }
    let unread = &board[unread_start..];
    let start = unread.len().saturating_sub(BOARD_WINDOW_ENTRIES);
    if start > 0 {
        out.push_str(&format!(
            "[历史摘要] 另有 {start} 条未读消息超出单轮窗口已折叠。\
             需要回查时用 TeamMessageRead 按成员/轮次/条数检索。\n\n"
        ));
    }
    for (_, line) in &unread[start..] {
        let text = match line {
            BoardLine::Text(text) => text.clone(),
            BoardLine::Message {
                sender_id,
                sender_name,
                target_id,
                target_name,
                content,
            } => match target_id.as_deref() {
                // 人类用户消息（成员化）：与成员消息同构，标注为用户发言。
                None if sender_id == crate::agent_team::team_session::USER_MEMBER_ID => {
                    format!("[用户消息]:\n{content}")
                }
                // 公共消息：全员见全文。
                None => format!("[公共消息 from {sender_name}]:\n{content}"),
                Some(target_id) if target_id == viewer => {
                    format!("[定向消息 from {sender_name}]:\n{content}")
                }
                Some(_) if sender_id == viewer => {
                    let target_name = target_name.as_deref().unwrap_or("成员");
                    format!("[团队动作] 你已向 {target_name} 发送定向消息")
                }
                Some(_) => {
                    let target_name = target_name.as_deref().unwrap_or("成员");
                    format!("[团队动作] {sender_name} 向 {target_name} 发送了定向消息")
                }
            },
        };
        out.push_str(&text);
        out.push_str("\n\n");
    }
    out
}

/// 解析文本中的 `@Name(agent_id=ID)` mention token，对照花名册过滤出有效成员。
///
/// 返回按出现顺序去重后的 `（member_id, 成员名）` 列表；以 **id 命中花名册**为
/// 有效性判据（名称仅展示，形如 `@随便(agent_id=ID)` 也算有效）。token 形态与
/// 前端 `MENTION_REGEX = /@([^(]+)\((agent_id)=([^)]+)\)/g` 对齐；其余 `@` 文本
/// 原样忽略。供停止态任务消息定向启动与黑板定向提示共用（纯函数，可测）。
pub fn parse_mentions(text: &str, members: &[TeamMember]) -> Vec<(String, String)> {
    mention_ids(text)
        .into_iter()
        .filter_map(|id| {
            members
                .iter()
                .find(|m| m.member_id == id)
                .map(|m| (m.member_id.clone(), m.name.clone()))
        })
        .collect()
}

/// 提取文本中 mention token 的成员 id（`@Name(agent_id=ID)` → `ID`），按出现
/// 顺序去重。token 语法与 [`parse_mentions`] 一致；**不校验花名册**，由调用方
/// 按各自上下文过滤（黑板定向提示对照成员列表、运行时干预对照 member_names +
/// 参与集合）。纯函数，可测。
pub(crate) fn mention_ids(text: &str) -> Vec<String> {
    const KEY: &str = "(agent_id=";
    let mut out: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find('@') {
        rest = &rest[at + 1..];
        let Some(open) = rest.find(KEY) else {
            break;
        };
        let name = &rest[..open];
        // 名称须为非空白原子 token（对齐前端渲染校验 `^@([^(\s]+)\(agent_id=…)$`）；
        // 带空格的 `@xxx (agent_id=ID)` 非组件产生的 token，判无效。
        if name.is_empty() || name.contains('(') || name.chars().any(char::is_whitespace) {
            continue;
        }
        let after_key = &rest[open + KEY.len()..];
        let Some(close) = after_key.find(')') else {
            break;
        };
        let id = &after_key[..close];
        rest = &after_key[close + 1..];
        if !out.iter().any(|oid| oid == id) {
            out.push(id.to_string());
        }
    }
    out
}
