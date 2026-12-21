//! `feed` — 团队运行摘要出口（ADR-010 D1/D2）：butler 回流最小闭环。
//!
//! agent_team 侧只负责组装信件文本（含团队/成员标识，一事件一行）并调用 sink；
//! sink 由 butler 侧在座位装配期注入（`activation::activate` →
//! `butler::team_feed::sink`），内部完成座位失效丢弃、kill switch 门禁与
//! `letter::deliver` 投递。未注入（butler 未激活 / 测试环境）时 emit 静默丢弃，
//! 团队运行零负担。
//!
//! 粒度取舍（ADR-010 D1）：只回流可监督事件（启停 / 成员回合终态 / 交付宣告），
//! 不转发成员闲聊与工具噪声；任务板与共识流转由管家经 `list_teams` 按需拉取。

use std::sync::{Arc, RwLock};

/// 信件单行摘要截断上限（字符，按字符截避免中文多字节截半）。
pub(crate) const LINE_MAX_CHARS: usize = 160;

/// 团队摘要投递 sink：入参为已组装的信件文本。实现方自行 fire-and-forget
/// （内部 spawn，调用方不等待）；同一实现只可能被座位装配覆盖替换。
pub type FeedSink = Arc<dyn Fn(String) + Send + Sync>;

/// 团队摘要出口。sink 缺省 `None`（butler 未激活 / 测试环境）。
#[derive(Default)]
pub struct ButlerFeed {
    sink: RwLock<Option<FeedSink>>,
}

impl ButlerFeed {
    /// 注入投递 sink（座位装配期调用；后注覆盖前注，座位切换即替换）。
    pub fn set_sink(&self, sink: FeedSink) {
        if let Ok(mut slot) = self.sink.write() {
            *slot = Some(sink);
        }
    }

    /// 发送一行摘要（fire-and-forget；sink 未注入即丢弃）。
    pub(crate) fn emit(&self, brief: String) {
        let sink = self.sink.read().ok().and_then(|slot| slot.clone());
        if let Some(sink) = sink {
            sink(brief);
        }
    }
}

/// 按字符截断（防中文多字节截半）；超限以 `…` 收尾，总长不超过 `max_chars`
/// （含省略号）。
pub(crate) fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let head: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{head}…")
}

/// 成员回合终态行：`[团队摘要] 「team」member 第 turn 轮完成。`
/// digest 为该回合最后一条 final assistant 文本（截断后附产出行）。
pub(crate) fn member_turn_line(
    team: &str,
    member: &str,
    turn: usize,
    outcome: &str,
    digest: Option<&str>,
) -> String {
    let outcome_text = match outcome {
        "completed" => "完成",
        "interrupted" => "被中断",
        "model_error" => "出错",
        other => other,
    };
    let mut line = format!("[团队摘要] 「{team}」{member} 第 {turn} 轮{outcome_text}。");
    if let Some(digest) = digest.map(str::trim).filter(|d| !d.is_empty()) {
        line.push_str("\n产出：");
        line.push_str(&truncate_chars(digest, LINE_MAX_CHARS));
    }
    line
}

/// 交付宣告行：`[团队摘要] 「team」member 交付 n 个文件。`
pub(crate) fn deliverables_line(team: &str, member: &str, turn: usize, files: &[String]) -> String {
    let listed = files.join("、");
    let mut line = format!("[团队摘要] 「{team}」{member} 第 {turn} 轮交付 {} 个文件。", files.len());
    if !listed.is_empty() {
        line.push_str(&truncate_chars(&format!("\n交付物：{listed}"), LINE_MAX_CHARS));
    }
    line
}

/// 团队启动行。
pub(crate) fn team_started_line(team: &str, team_id: &str, members: usize) -> String {
    format!("[团队摘要] 「{team}」（{team_id}）已启动，共 {members} 名成员。")
}

/// 团队运行结束行。
pub(crate) fn team_finished_line(team: &str, team_id: &str) -> String {
    format!("[团队摘要] 「{team}」（{team_id}）运行已结束。")
}

#[cfg(test)]
#[path = "feed_tests.rs"]
mod tests;
