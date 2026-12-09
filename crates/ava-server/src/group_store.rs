//! 群聊本地镜像存储（实例全局，不按工作区隔离；按用户分区落盘）。
//!
//! 落盘布局（`<分区根>/groups/`，`open` 接收分区根：
//! `UserPartition::root()`；公共根即 `<data_dir>/groups/`）：
//!
//! ```text
//! <root>/groups/
//! ├── index.json                  # 群元数据镜像索引（Vec<GroupMirror>）
//! └── <group_id>/messages.jsonl   # 群消息流镜像（每行一条 JSON，追加写）
//! ```
//!
//! square 是群目录与消息存档的权威；本镜像仅供本实例 UI 渲染与智能体
//! 回溯，重建可直接以 square 数据回源（历史补齐）。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 镜像中的群成员信息（来自 square 群目录/事件）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MirrorMember {
    pub peer_id: String,
    #[serde(default)]
    pub name: String,
    /// `owner` | `member`。
    #[serde(default = "default_member_role")]
    pub role: String,
    /// `Invited` | `Joined`。
    #[serde(default = "default_member_status")]
    pub status: String,
    /// 是否为本实例自身（前端区分自己/他人消息渲染）。
    #[serde(default)]
    pub is_self: bool,
}

fn default_member_role() -> String {
    "member".to_string()
}

fn default_member_status() -> String {
    "Joined".to_string()
}

/// 群元数据镜像。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GroupMirror {
    pub id: String,
    pub name: String,
    pub owner_id: String,
    /// 本实例在该群的角色：`owner` | `member`。
    pub my_role: String,
    /// 本实例在该群的状态：`Joined` | `Invited`。
    pub my_status: String,
    #[serde(default)]
    pub members: Vec<MirrorMember>,
    /// 群创建时间（Unix 秒）。
    #[serde(default)]
    pub created_at: i64,
    /// 未读消息数（收到他人消息自增，标记已读清零）。
    #[serde(default)]
    pub unread: u64,
    /// 最后已读消息 id。
    #[serde(default)]
    pub last_read_id: Option<String>,
    /// 本实例在该群的回复策略：`mention_only` | `smart` | `mute`。
    #[serde(default = "default_policy")]
    pub policy: String,
}

fn default_policy() -> String {
    "mention_only".to_string()
}

impl GroupMirror {
    /// 从 square 群目录信息（`GroupInfo` JSON）构造镜像（本实例视角）。
    pub fn from_square_group(group: &Value, agent_id: &str) -> Option<Self> {
        let id = group.get("id").and_then(Value::as_str)?.to_string();
        let members: Vec<MirrorMember> = group
            .get("members")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| {
                        Some(MirrorMember {
                            peer_id: m.get("peer_id").and_then(Value::as_str)?.to_string(),
                            name: m
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                            role: m
                                .get("role")
                                .and_then(Value::as_str)
                                .unwrap_or("member")
                                .to_string(),
                            status: m
                                .get("status")
                                .and_then(Value::as_str)
                                .unwrap_or("Joined")
                                .to_string(),
                            is_self: false,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        // 标注本实例自身成员（前端区分自己/他人消息）。
        let members: Vec<MirrorMember> = members
            .into_iter()
            .map(|mut m| {
                m.is_self = m.peer_id == agent_id;
                m
            })
            .collect();
        let mine = members.iter().find(|m| m.peer_id == agent_id);
        Some(Self {
            id,
            name: group
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            owner_id: group
                .get("owner_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            my_role: mine
                .map(|m| m.role.clone())
                .unwrap_or_else(|| "member".to_string()),
            my_status: mine
                .map(|m| m.status.clone())
                .unwrap_or_else(|| "Invited".to_string()),
            members,
            created_at: group
                .get("created_at")
                .and_then(Value::as_i64)
                .unwrap_or_default(),
            unread: 0,
            last_read_id: None,
            policy: default_policy(),
        })
    }
}

/// 群镜像存储（进程内缓存 + 落盘）。
pub struct GroupStore {
    dir: PathBuf,
    index: Mutex<Vec<GroupMirror>>,
}

impl GroupStore {
    /// 打开存储目录并加载索引（文件缺失/损坏时回退空索引）。
    pub fn open(data_dir: &Path) -> Self {
        let dir = data_dir.join("groups");
        let _ = std::fs::create_dir_all(&dir);
        let index = std::fs::read_to_string(dir.join("index.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<GroupMirror>>(&s).ok())
            .unwrap_or_default();
        Self {
            dir,
            index: Mutex::new(index),
        }
    }

    /// 全量群镜像列表（快照）。
    pub fn list(&self) -> Vec<GroupMirror> {
        self.index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// 按 id 取群镜像。
    pub fn get(&self, group_id: &str) -> Option<GroupMirror> {
        self.index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|g| g.id == group_id)
            .cloned()
    }

    /// 插入或更新群镜像并落盘。
    pub fn upsert(&self, mirror: GroupMirror) {
        let mut index = self
            .index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match index.iter_mut().find(|g| g.id == mirror.id) {
            Some(existing) => *existing = mirror,
            None => index.push(mirror),
        }
        self.persist(&index);
    }

    /// 就地修改群镜像并落盘；群不存在返回 false。
    pub fn update(&self, group_id: &str, f: impl FnOnce(&mut GroupMirror)) -> bool {
        let mut index = self
            .index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(mirror) = index.iter_mut().find(|g| g.id == group_id) else {
            return false;
        };
        f(mirror);
        self.persist(&index);
        true
    }

    /// 移除群镜像（含消息文件）并落盘。
    pub fn remove(&self, group_id: &str) {
        let mut index = self
            .index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        index.retain(|g| g.id != group_id);
        self.persist(&index);
        let _ = std::fs::remove_file(self.messages_path(group_id));
    }

    fn persist(&self, index: &[GroupMirror]) {
        if let Ok(bytes) = serde_json::to_vec_pretty(index) {
            let _ = std::fs::write(self.dir.join("index.json"), bytes);
        }
    }

    // --- 群会话绑定（AgentPerceiver 复用同一 transcript 会话，保证回复连续性）---

    fn session_binding_path(&self, group_id: &str) -> PathBuf {
        let safe = group_id.replace(['/', '\\', ':'], "_");
        self.dir.join(safe).join("session_id.txt")
    }

    /// 读取群绑定的唤起会话 id（未创建过返回 None）。
    pub fn session_binding(&self, group_id: &str) -> Option<String> {
        std::fs::read_to_string(self.session_binding_path(group_id))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    /// 写入群绑定的唤起会话 id。
    pub fn set_session_binding(&self, group_id: &str, session_id: &str) {
        let path = self.session_binding_path(group_id);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, session_id);
    }

    /// 按绑定的会话 id 反查群 id（遍历群索引逐个比对绑定文件；群数量级小、
    /// 且每次重启每会话仅反查一次，无需反向索引）。未绑定返回 `None`。
    pub fn group_id_for_session(&self, session_id: &str) -> Option<String> {
        self.index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|g| self.session_binding(&g.id).as_deref() == Some(session_id))
            .map(|g| g.id.clone())
    }

    fn messages_path(&self, group_id: &str) -> PathBuf {
        // group_id 由 square 生成（uuid/受控 id），仍防御路径逃逸。
        let safe = group_id.replace(['/', '\\', ':'], "_");
        self.dir.join(safe).join("messages.jsonl")
    }

    /// 追加一条群消息镜像（JSON 行）。
    pub fn append_message(&self, group_id: &str, message: &Value) {
        let path = self.messages_path(group_id);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        use std::io::Write;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let line = serde_json::to_string(message).unwrap_or_default();
            let _ = writeln!(file, "{line}");
        }
    }

    /// 读取群消息镜像（时间升序）。`before_id` 存在时仅返回该消息之前的消息；
    /// `limit` 限制返回条数（取末尾）。
    pub fn read_messages(
        &self,
        group_id: &str,
        limit: usize,
        before_id: Option<&str>,
    ) -> Vec<Value> {
        let path = self.messages_path(group_id);
        let Ok(content) = std::fs::read_to_string(&path) else {
            return Vec::new();
        };
        let mut messages: Vec<Value> = content
            .lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        if let Some(before) = before_id {
            if let Some(pos) = messages
                .iter()
                .position(|m| m.get("id").and_then(Value::as_str) == Some(before))
            {
                messages.truncate(pos);
            }
        }
        if messages.len() > limit {
            messages = messages.split_off(messages.len() - limit);
        }
        messages
    }

    /// 已存在的消息 id 集合（幂等去重用）。
    pub fn message_ids(&self, group_id: &str) -> HashSet<String> {
        self.read_messages(group_id, usize::MAX, None)
            .iter()
            .filter_map(|m| m.get("id").and_then(Value::as_str))
            .map(str::to_string)
            .collect()
    }
}

#[cfg(test)]
#[path = "group_store_tests.rs"]
mod tests;
