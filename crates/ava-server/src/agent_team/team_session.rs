//! 团队协调日志（独立于常规会话的模型与持久化）。
//!
//! 单一事实源（设计文档 §5 阶段 2）：成员产出的事实源是成员 transcript
//! （`members/<memberId>.jsonl`），本日志仅承载**协调面事件**，不抄录任何成员
//! 产出副本。存储：团队元数据目录下固定文件 `team_sessions.jsonl`，append-only，
//! 每条记录为一行 JSON（`TeamSessionEntry`）。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 人类用户在团队消息流中的成员身份（与智能体成员同构：用户也是团队成员）。
///
/// 用户消息不再走 `god_input` 特殊通道，而是以该身份发布为 `member_message`，
/// 与成员消息共享同一事实源、同一渲染与同一投递语义。
pub const USER_MEMBER_ID: &str = "user";
/// 人类用户显示名。
pub const USER_MEMBER_NAME: &str = "用户";

/// 协调日志中的单条记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamSessionEntry {
    /// 记录类型：`god_input`（上帝视角干预）/ `system`（系统事件）/
    /// `team_action`（看板/共识动作）/ `member_message`（成员定向消息）/
    /// `team_deliverables`（交付宣告）。
    #[serde(rename = "type")]
    pub kind: String,
    /// 发起成员 id（god_input / system 为 `None`；member_message 为 sender）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member_id: Option<String>,
    /// 成员显示名（便于回读展示；member_message 为 sender 显示名）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// 定向消息目标成员 id（仅 `member_message`；旧条目缺失 → `None`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    /// 定向消息目标成员显示名（仅 `member_message`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_name: Option<String>,
    /// 文本内容（member_message 为消息正文）。
    pub text: String,
    /// 时间戳（毫秒）。
    pub ts: u64,
    /// 写入时的团队轮次（1-based；轮次开始前的条目为 `None`）。调度器写入时统一
    /// 盖章，`TeamMessageRead` 的 `since_turn` 直接按此字段过滤——不再依赖
    /// 「第 N 个 system 条目」的时间戳近似（该近似在 mention 提示 / 扩员提示
    /// 额外写 system 条目时会错位）。旧日志缺该字段 → `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<usize>,
}

impl TeamSessionEntry {
    /// 盖上当前轮次（调度器写入协调日志时统一调用；`None` 表示轮次未知）。
    pub fn with_turn(mut self, turn: Option<usize>) -> Self {
        self.turn = turn;
        self
    }

    /// 系统事件（团队主题落定等调度器自发事件）。
    pub fn system(text: impl Into<String>) -> Self {
        Self {
            kind: "system".into(),
            member_id: None,
            name: None,
            target_id: None,
            target_name: None,
            text: text.into(),
            ts: now_millis(),
            turn: None,
        }
    }

    /// 上帝视角干预。
    pub fn god_input(text: impl Into<String>) -> Self {
        Self {
            kind: "god_input".into(),
            member_id: None,
            name: None,
            target_id: None,
            target_name: None,
            text: text.into(),
            ts: now_millis(),
            turn: None,
        }
    }

    /// 团队动作通知（成员经团队工具产生的看板/共识变更，`team_action`）。
    pub fn team_action(
        member_id: impl Into<String>,
        name: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            kind: "team_action".into(),
            member_id: Some(member_id.into()),
            name: Some(name.into()),
            target_id: None,
            target_name: None,
            text: text.into(),
            ts: now_millis(),
            turn: None,
        }
    }

    /// 成员交付宣告（成员 Present 成功后经调度器中继，`team_deliverables`）。
    /// `text` 为 JSON 载荷：`{ member_id, name, turn, files: [{path, display, description}] }`。
    pub fn team_deliverables(
        member_id: impl Into<String>,
        name: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            kind: "team_deliverables".into(),
            member_id: Some(member_id.into()),
            name: Some(name.into()),
            target_id: None,
            target_name: None,
            text: text.into(),
            ts: now_millis(),
            turn: None,
        }
    }

    /// 人类用户消息（`member_message`，sender 固定为用户成员身份）。
    ///
    /// 用户与智能体成员同构：消息进同一消息流、同一渲染路径。`target_id` 为
    /// `None` 时是公共消息（全员可见全文）；mention 定向仅影响**投递**（运行中
    /// 插话 / 停止态定向启动），不改变消息在流中的公共可见性。
    pub fn user_message(text: impl Into<String>) -> Self {
        Self {
            kind: "member_message".into(),
            member_id: Some(USER_MEMBER_ID.into()),
            name: Some(USER_MEMBER_NAME.into()),
            target_id: None,
            target_name: None,
            text: text.into(),
            ts: now_millis(),
            turn: None,
        }
    }

    /// 成员消息（`member_message`，借鉴 dsh agent-team sendMessage）。
    ///
    /// sender（`member_id`/`name`）→ target（`target_id`/`target_name`），`text`
    /// 为消息正文。`target_id` 为 `None` 时是**公共消息**：全员在下一轮黑板输入中
    /// 看到全文。定向消息落盘即送达确认：目标成员在**下一个轮转回合**的黑板输入
    /// 中看到全文（对齐 dsh inbox 的 step boundary 语义）；发送者看到回执，其余
    /// 成员只见「信封」摘要——黑板仍是协调面权威，消息是其按需过滤渲染。
    pub fn member_message(
        sender_id: impl Into<String>,
        sender_name: impl Into<String>,
        target_id: Option<&str>,
        target_name: Option<&str>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            kind: "member_message".into(),
            member_id: Some(sender_id.into()),
            name: Some(sender_name.into()),
            target_id: target_id.map(str::to_string),
            target_name: target_name.map(str::to_string),
            text: text.into(),
            ts: now_millis(),
            turn: None,
        }
    }
}

/// 团队协调日志：加载后持有全部条目，追加时同步落盘。
#[derive(Debug, Clone)]
pub struct TeamSession {
    path: PathBuf,
    entries: Vec<TeamSessionEntry>,
}

impl TeamSession {
    /// 加载或新建协调日志（固定文件 `team_sessions.jsonl`）。
    ///
    /// 已存在则逐行解析恢复；否则创建空日志（不落盘，待首次 append 时创建文件）。
    /// 检测到旧版抄录条目（`member_output` / `tool_step`）时**整体重置为空**并清空
    /// 文件：成员产出的事实源已迁移至成员 transcript，旧抄录副本不迁移、直接废弃。
    pub fn load_or_create(path: &Path) -> Result<Self, String> {
        let mut entries = Vec::new();
        if path.exists() {
            let raw = fs::read_to_string(path).map_err(|e| format!("读取团队会话失败: {e}"))?;
            for (i, line) in raw.lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                let entry: TeamSessionEntry = serde_json::from_str(line)
                    .map_err(|e| format!("解析团队会话第 {} 行失败: {e}", i + 1))?;
                entries.push(entry);
            }
            if entries
                .iter()
                .any(|e| matches!(e.kind.as_str(), "member_output" | "tool_step"))
            {
                entries.clear();
                fs::write(path, "").map_err(|e| format!("重置团队会话失败: {e}"))?;
            }
        }
        Ok(Self {
            path: path.to_path_buf(),
            entries,
        })
    }

    /// 追加一条记录到日志并落盘（append-only）。
    pub fn append(&mut self, entry: TeamSessionEntry) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|e| format!("打开团队会话失败: {e}"))?;
        let line = serde_json::to_string(&entry).map_err(|e| e.to_string())?;
        writeln!(file, "{line}").map_err(|e| format!("写入团队会话失败: {e}"))?;
        self.entries.push(entry);
        Ok(())
    }

    /// 追加系统事件（`turn` 为写入时的团队轮次；轮次开始前为 `None`）。
    pub fn append_system(&mut self, text: &str, turn: Option<usize>) -> Result<(), String> {
        self.append(TeamSessionEntry::system(text).with_turn(turn))
    }

    /// 追加上帝视角干预（`turn` 为写入时的团队轮次；停止态为 `None`）。
    pub fn append_god_input(&mut self, text: &str, turn: Option<usize>) -> Result<(), String> {
        self.append(TeamSessionEntry::god_input(text).with_turn(turn))
    }

    /// 追加人类用户消息（成员化：`member_message` + 用户身份）。
    pub fn append_user_message(&mut self, text: &str, turn: Option<usize>) -> Result<(), String> {
        self.append(TeamSessionEntry::user_message(text).with_turn(turn))
    }

    /// 全部历史条目（按时间序）。
    pub fn entries(&self) -> &[TeamSessionEntry] {
        &self.entries
    }

    /// 会话文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// 当前毫秒时间戳。
fn now_millis() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "team_session_tests.rs"]
mod tests;
