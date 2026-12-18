//! `transcript` — 会话/消息持久化的**唯一权威**子模块（原 `ava-transcript` crate）。
//!
//! 会话存储机制：
//! - 每个会话一个 JSONL 文件，逐项追加写行（append-only），每行一个带 `type`
//!   判别字段与 `uuid`/`parentUuid` 血缘链的 transcript item。
//! - 存储目录：`~/.ava-ai/projects/<project-dir>/<sessionId>.jsonl`（`~/.ava-ai`
//!   对应用户系统文件夹；可用 `AVA_HOME` 覆盖）。
//! - `project-dir` 由工作目录派生为 dsh 兼容的可读键（见 [`project_key`]），
//!   不同工作目录的会话相互隔离。
//!
//! 仅会话级 crate（ava-server 等）依赖本子模块；`ava-tools` / `ava-toolkit`
//! / `ava-providers` / `ava-agents` 等非会话 crate 不得依赖本子模块。
//!
//! 内容块类型：`text` / `thinking` / `tool_use` / `tool_result`，
//! 消息角色 `user` / `assistant` / `tool`。`tool_use` 的真实参数（`input`）、真实
//! `tool_use_id` 都会被保留，保证会话文件结构稳定可回放。

use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use self::projection::ProjectionObserver;

/// `/goal` 持久化目标状态机，用于会话级 crate
/// 复用（`ava-cli` / `ava-server`）。
pub mod goal;

/// `/goal` 命令服务层（CAS → 门禁 → append 单入口）：宿主（HTTP 路由 /
/// 模型工具 / CLI 斜杠命令）共用同一权威实现，不得绕过直写事件流。
pub mod goal_service;

/// 会话投影契约（`SessionProjection` trait + 投影键 + 会话头）：transcript
/// 事件流之上派生视图的折叠单元定义（消费方与驱动器契约，对齐 dsh
/// session-projection 三方拆分）。
pub mod projection;

/// 旧哈希项目目录 → 可读键目录的一次性迁移。
pub mod migration;

/// 用户分区目录解析（用户级数据隔离：进程级当前用户 + fail-closed 派生）。
pub mod user;

/// 用户分区上下文值类型（去进程级化基座）：构造期固定绝对路径，显式传递。
pub mod partition;

pub use partition::UserPartition;
// 兼容再导出：进程级 API 已标 `#[deprecated]`，此处保留旧路径供既有调用方编译。
#[allow(deprecated)]
pub use user::{
    anonymous_partition_dir, clear_current_user, current_user, jobs_dir_or, logs_dir_or,
    partition_dir_for, partition_dir_or, set_current_user, user_data_dir, validate_user_id,
    UserPathError,
};

/// 会话历史检索（跨会话全文搜索 + 命中上下文窗口读取）。
pub mod search;

/// 用户系统文件夹（数据根目录缺省名）。
pub const USER_DIR_NAME: &str = ".ava-ai";
/// transcript 存储在 `AVA_HOME` 或用户目录（默认 `.ava-ai`）。
const DATA_DIR_ENV: &str = "AVA_HOME";
const SESSION_VERSION: u32 = 1;

static SESSION_ID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// 消息角色（持久化）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TranscriptRole {
    User,
    Assistant,
    Tool,
    /// 系统通知（上下文压缩、中断、模型切换等），独立 role 便于展示侧过滤。
    Notice,
}

/// 内容块（transcript 行内 content 块数组）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TranscriptBlock {
    Text { text: String },
    Thinking { thinking: String },
    ToolUse { id: String, name: String, input: Value },
    /// 工具结果：`content` 为文本正文；媒体结果（截图/查看图片等）的图片以 data URL
    /// 结构化进 `images`，
    /// base64 不再整体序列化进 content。`#[serde(default)]` 保证旧文件（无该字段）向后兼容。
    /// `added_tool_names` 为工具声明引入的工具名（发现回注，跨轮水合依据），
    /// 旧文件缺省为空集、空集不序列化。
    ToolResult {
        tool_use_id: String,
        content: String,
        is_error: bool,
        #[serde(default)]
        images: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        added_tool_names: Vec<String>,
    },
    /// 用户消息附件（图片/文件），持久化元信息供历史回读展示。
    Attachment { name: String, path: String, mime: String },
}

/// transcript 消息来源结构化标记（对齐 dsh message.source）。
///
/// 模型可见的注入内容无法通过伪造正文表达来源（完整性），结构化字段是
/// 唯一可信载体：fold 侧据此派生 goal 轮次计数，展示侧据此区分续跑轮。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TranscriptSource {
    /// goal 轮次消息（goal 续跑驱动发起的 user 轮输入）。
    Goal { goal_id: String, round: u32 },
}

/// 一条持久化消息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptMessage {
    pub role: TranscriptRole,
    pub content: Vec<TranscriptBlock>,
    /// 来源结构化标记（`None` = 用户 / 引擎普通消息；goal 续跑轮 user 消息
    /// 携带 [`TranscriptSource::Goal`]，供 goal fold 派生轮次计数）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<TranscriptSource>,
}

/// 上下文占用快照（`result` item 携带的 usage 信息）：
/// 服务端据此在页面刷新 / 进程重启后恢复上下文占比，无需等待下一轮 turn_end。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct TranscriptContextUsage {
    pub used_tokens: u32,
    pub max_tokens: u32,
    pub used_percent: u32,
}

/// 一条 transcript item（JSONL 一行）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptItem {
    /// `user` / `assistant` / `result` / `summary`。
    #[serde(rename = "type")]
    pub item_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uuid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_uuid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<TranscriptMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtype: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_meta: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// 回合应答智能体显示名（仅 user item 携带，落盘时定格；None = 旧数据/无绑定信息）。
    /// 供前端历史回读按轮还原身份，不随会话绑定切换而回写。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    /// 回合结束时的上下文占用快照（仅 result item 携带；None = 旧数据/无 usage）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<TranscriptContextUsage>,
    /// 模型错误详情（仅 result item 携带 `model_error` 终态时随行）：provider 报文
    /// 原文（如 prompt too long 的窗口真值），供恢复后错误通知展示。None = 旧数据
    /// / 非错误终态。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// 事件落盘时间（epoch 毫秒，append 唯一入口统一打点；fork 克隆等已带时间的
    /// item 保留原值。None = 旧格式数据缺字段，或尚未经 append 的内存构造项）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ts_ms: Option<u64>,
}

/// 一个可持久化的会话。
///
/// - `append_*` 把新消息追加进内存 list 并**追加写**到 JSONL（append-only）。
/// - `load` / `resume` 支持从文件恢复并继续追加以维持血缘链。
#[derive(Clone)]
pub struct Session {
    pub version: u32,
    pub session_id: String,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    /// 归属工作目录（会话绑定）。
    pub workspace_root: PathBuf,
    /// 已持久化的 transcript items（按序）。
    pub items: Vec<TranscriptItem>,
    /// 会话 JSONL 文件路径。
    pub path: PathBuf,
    /// 最近一条 item 的 uuid（作为下一条的 parent）。
    last_uuid: Option<String>,
    /// 投影观察者（append 落盘成功后同步回调；Arc 共享以保持 `derive(Clone)`
    /// 语义——克隆出的会话副本共享同一观察者列表）。
    observers: Arc<Mutex<Vec<ProjectionObserver>>>,
}

/// 手写 `Debug`：投影观察者为 `dyn Fn`（不实现 `Debug`），只输出其数量。
impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("version", &self.version)
            .field("session_id", &self.session_id)
            .field("created_at_ms", &self.created_at_ms)
            .field("updated_at_ms", &self.updated_at_ms)
            .field("workspace_root", &self.workspace_root)
            .field("items", &self.items)
            .field("path", &self.path)
            .field("last_uuid", &self.last_uuid)
            .field(
                "observers",
                &self
                    .observers
                    .lock()
                    .map(|o| o.len())
                    .unwrap_or_default(),
            )
            .finish()
    }
}

impl Session {
    /// 在指定存储目录下新开会话。
    pub fn start(store_dir: &Path, workspace_root: &Path) -> Result<Self, TranscriptError> {
        let now = now_millis();
        let session_id = generate_session_id(now);
        let path = store_dir.join(format!("{session_id}.jsonl"));
        Ok(Self {
            version: SESSION_VERSION,
            session_id,
            created_at_ms: now,
            updated_at_ms: now,
            workspace_root: workspace_root.to_path_buf(),
            items: Vec::new(),
            path,
            last_uuid: None,
            observers: Arc::new(Mutex::new(Vec::new())),
        })
    }

    /// 指定会话 id（预生成预留场景，如 butler 三段式派发 §5.2.2：roster 先以
    /// 预生成 id 落盘 flush，create 再用同一 id）。同步重算 transcript 路径，
    /// 保证 id 与落盘文件名一致。
    pub fn with_session_id(mut self, session_id: String) -> Result<Self, TranscriptError> {
        validate_session_id(&session_id)?;
        self.session_id = session_id;
        self.path = self
            .path
            .with_file_name(format!("{}.jsonl", self.session_id));
        Ok(self)
    }

    /// 追加一条用户消息。`uuid` 由调用方供给（生成点契约见 [`next_uuid`]）。
    pub fn append_user(&mut self, uuid: &str, text: &str) -> Result<String, TranscriptError> {
        self.append_user_with_attachments(uuid, text, &[], None, /* source */ None)
    }

    /// 追加一条用户消息（可携带附件元信息与来源标记，供历史回读展示）。
    ///
    /// `agent_name` 为本回合应答智能体的显示名（回合开始时定格，不随后续切换回写；
    /// 主智能体传 `Some("Ava")`，未知传 `None`）。`source` 为来源结构化标记（goal
    /// 续跑轮传 `Some(TranscriptSource::Goal { .. })`，普通用户轮传 `None`）——
    /// fold 侧据此派生 goal 轮次计数（轮次推进的唯一持久载体）。
    pub fn append_user_with_attachments(
        &mut self,
        uuid: &str,
        text: &str,
        attachments: &[(String, String, String)],
        agent_name: Option<&str>,
        source: Option<TranscriptSource>,
    ) -> Result<String, TranscriptError> {
        let uuid = uuid.to_string();
        let mut content = vec![TranscriptBlock::Text { text: text.to_string() }];
        for (name, path, mime) in attachments {
            content.push(TranscriptBlock::Attachment {
                name: name.clone(),
                path: path.clone(),
                mime: mime.clone(),
            });
        }
        let item = TranscriptItem {
            item_type: "user".into(),
            uuid: Some(uuid.clone()),
            parent_uuid: self.last_uuid.clone(),
            message: Some(TranscriptMessage {
                role: TranscriptRole::User,
                content,
                source,
            }),
            result: None,
            subtype: None,
            is_meta: None,
            session_id: Some(self.session_id.clone()),
            agent_name: agent_name.map(String::from),
            context_usage: None,
            error: None,
            ts_ms: None,
        };
        self.append(item)?;
        Ok(uuid)
    }

    /// 追加一条 meta 用户消息（落盘带 `is_meta` 标记）。
    ///
    /// 注入类内容（mention 路由规则等）作为**独立** user item 落盘并带 `is_meta` 标记：
    /// 模型上下文可见（resume/compact 重建时照常回放），展示侧按标记过滤不渲染，
    /// 与用户手打消息在数据层保持分离。
    pub fn append_user_meta(&mut self, uuid: &str, text: &str) -> Result<String, TranscriptError> {
        let uuid = uuid.to_string();
        let item = TranscriptItem {
            item_type: "user".into(),
            uuid: Some(uuid.clone()),
            parent_uuid: self.last_uuid.clone(),
            message: Some(TranscriptMessage {
                role: TranscriptRole::User,
                content: vec![TranscriptBlock::Text { text: text.to_string() }],
                source: None,
            }),
            result: None,
            subtype: None,
            is_meta: Some(true),
            session_id: Some(self.session_id.clone()),
            agent_name: None,
            context_usage: None,
            error: None,
            ts_ms: None,
        };
        self.append(item)?;
        Ok(uuid)
    }

    /// 追加一条 assistant 消息（文本 + 真实 tool_use 块）。`uuid` 由调用方供给。
    pub fn append_assistant(
        &mut self,
        uuid: &str,
        text: &str,
        thinking: &str,
        tool_calls: &[(String, String, Value)],
    ) -> Result<String, TranscriptError> {
        let mut content = Vec::new();
        if !thinking.is_empty() {
            content.push(TranscriptBlock::Thinking { thinking: thinking.to_string() });
        }
        if !text.is_empty() {
            content.push(TranscriptBlock::Text { text: text.to_string() });
        }
        for (id, name, input) in tool_calls {
            content.push(TranscriptBlock::ToolUse {
                id: id.clone(),
                name: name.clone(),
                input: input.clone(),
            });
        }
        let uuid = uuid.to_string();
        let item = TranscriptItem {
            item_type: "assistant".into(),
            uuid: Some(uuid.clone()),
            parent_uuid: self.last_uuid.clone(),
            message: Some(TranscriptMessage { role: TranscriptRole::Assistant, content, source: None }),
            result: None,
            subtype: None,
            is_meta: Some(false),
            session_id: Some(self.session_id.clone()),
            agent_name: None,
            context_usage: None,
            error: None,
            ts_ms: None,
        };
        self.append(item)?;
        Ok(uuid)
    }

    /// 追加一条工具结果消息。
    ///
    /// `parent_uuid` 应指向发起该工具调用的 assistant 消息 uuid，
    /// 缺省回退到顺序 `last_uuid`。
    /// 这样并行工具结果在血缘链上正确归位到各自的 assistant 之后。
    pub fn append_tool_result(
        &mut self,
        uuid: &str,
        tool_use_id: &str,
        tool_name: &str,
        output: String,
        is_error: bool,
        parent_uuid: Option<&str>,
    ) -> Result<String, TranscriptError> {
        self.append_tool_result_with_images(
            uuid,
            tool_use_id,
            tool_name,
            output,
            Vec::new(),
            is_error,
            Vec::new(),
            parent_uuid,
        )
    }

    /// 追加一条带结构化图片的工具结果消息。
    ///
    /// `images` 为图片 data URL 列表（媒体工具结果），与文本 `output` 分离落盘：
    /// transcript 体积数量级下降（base64 不再整体进 content），恢复侧直接读字段。
    // 参数均为语义明确的必有字段（uuid/血缘/工具标识/文本/图片/错误位/引入工具），
    // 聚合为参数对象反而增加调用侧噪音，故显式豁免。
    #[allow(clippy::too_many_arguments)]
    pub fn append_tool_result_with_images(
        &mut self,
        uuid: &str,
        tool_use_id: &str,
        tool_name: &str,
        output: String,
        images: Vec<String>,
        is_error: bool,
        added_tool_names: Vec<String>,
        parent_uuid: Option<&str>,
    ) -> Result<String, TranscriptError> {
        let mut content = vec![TranscriptBlock::ToolResult {
            tool_use_id: tool_use_id.to_string(),
            content: output,
            is_error,
            images,
            added_tool_names,
        }];
        // 附带上工具名，便于阅读侧归因（血缘关联仍以 tool_use_id 为准）。
        if !tool_name.is_empty() {
            content.push(TranscriptBlock::Text {
                text: format!("[result of {tool_name}]"),
            });
        }
        let uuid = uuid.to_string();
        let parent = parent_uuid
            .map(String::from)
            .or_else(|| self.last_uuid.clone());
        let item = TranscriptItem {
            item_type: "assistant".into(),
            uuid: Some(uuid.clone()),
            parent_uuid: parent,
            message: Some(TranscriptMessage { role: TranscriptRole::Tool, content, source: None }),
            result: None,
            subtype: None,
            is_meta: Some(false),
            session_id: Some(self.session_id.clone()),
            agent_name: None,
            context_usage: None,
            error: None,
            ts_ms: None,
        };
        self.append(item)?;
        Ok(uuid)
    }

    /// 追加一条系统通知（上下文压缩、中断、模型切换等），落盘为 `notice` item。
    ///
    /// `kind` 用 `subtype` 承载（如 `compacted` / `interrupted` / `model_switch`），
    /// `text` 作为消息文本，便于回读侧按 `role: "notice"` + `kind` 还原渲染。
    pub fn append_notice(
        &mut self,
        uuid: &str,
        kind: &str,
        text: &str,
    ) -> Result<String, TranscriptError> {
        self.append_notice_with_usage(uuid, kind, text, None)
    }

    /// 记录系统通知并携带上下文占用快照（压缩后占比随 notice item 落盘，
    /// 供会话重载 / 进程重启后直接恢复压缩后占比，无需等下一轮 result）。
    pub fn append_notice_with_usage(
        &mut self,
        uuid: &str,
        kind: &str,
        text: &str,
        usage: Option<TranscriptContextUsage>,
    ) -> Result<String, TranscriptError> {
        let uuid = uuid.to_string();
        let item = TranscriptItem {
            item_type: "notice".into(),
            uuid: Some(uuid.clone()),
            parent_uuid: self.last_uuid.clone(),
            message: Some(TranscriptMessage {
                role: TranscriptRole::Notice,
                content: vec![TranscriptBlock::Text { text: text.to_string() }],
                source: None,
            }),
            result: None,
            subtype: Some(kind.to_string()),
            is_meta: Some(false),
            session_id: Some(self.session_id.clone()),
            agent_name: None,
            context_usage: usage,
            error: None,
            ts_ms: None,
        };
        self.append(item)?;
        Ok(uuid)
    }

    /// 登记窗口契约记录（ava-server 阶段 B，S2「窗口有主」）：会话内
    /// provider/model/解析窗口/来源任一变化时持久化一条 `request_context`
    /// notice item，payload 为 JSON（`{"provider","model","context_window","source"}`）。
    ///
    /// log-only：历史重建跳过 Notice 不进模型上下文；读侧按 `subtype ==
    /// "request_context"` 反扫恢复「本会话最近一次登记的窗口」。
    pub fn append_request_context(
        &mut self,
        uuid: &str,
        provider: &str,
        model: &str,
        context_window: u32,
        source: &str,
    ) -> Result<String, TranscriptError> {
        let payload = serde_json::json!({
            "provider": provider,
            "model": model,
            "context_window": context_window,
            "source": source,
        });
        self.append_notice(uuid, "request_context", &payload.to_string())
    }

    /// 判断会话尾部是否处于「可重试的错误」状态（retry 入口守卫）。
    ///
    /// 倒序遍历 items：
    /// - `result` item（run 终态权威落盘，无 message）：`result == "model_error"`
    ///   → `true`；其余终态（`completed` / `interrupted` / `max_turns_exceeded`，
    ///   注意 `subtype` 仅成功/失败大类，`interrupted` 也是 `"error"`）→ `false`
    ///   （已完成 / 用户终止 / 容量收口的回合不可重试）；
    /// - 其余无 message 的元条目（`summary`）跳过；
    /// - 首个带 message 的条目非 notice → `false`（错误后已有新内容，不可重试）；
    /// - notice kind = `model_switch` → 继续向前（换模型后仍可重试同一错误）；
    /// - 其余 kind → 仅 `kind == "error"` 可重试（防御：run_end 的 error notice
    ///   是前端 live 投影，不落盘；此分支覆盖手工构造 / 历史遗留形态）；
    ///   空会话返回 `false`。
    pub fn tail_is_retriable_error(&self) -> bool {
        for item in self.items.iter().rev() {
            if item.message.is_none() && item.item_type == "result" {
                return item.result.as_deref() == Some("model_error");
            }
            let Some(msg) = &item.message else { continue };
            if msg.role != TranscriptRole::Notice {
                return false;
            }
            let kind = item.subtype.as_deref().unwrap_or("");
            if kind == "model_switch" {
                continue;
            }
            return kind == "error";
        }
        false
    }

    /// 最后一条非 meta 用户 item 的 uuid（重试的回拨锚点）。
    ///
    /// meta 用户条目（goal 续跑等 `record_user_meta` 落盘）不作为锚点：
    /// 重试回拨到用户真实输入处。
    pub fn last_non_meta_user_uuid(&self) -> Option<String> {
        self.items
            .iter()
            .rev()
            .find(|i| {
                i.message
                    .as_ref()
                    .is_some_and(|m| m.role == TranscriptRole::User)
                    && i.is_meta != Some(true)
            })
            .and_then(|i| i.uuid.clone())
    }

    /// 把血缘叶子指针回拨到指定 uuid（重试的回拨锚点）。
    ///
    /// 不删除、不改写任何既有 items（append-only 不变量保持）：仅把 `last_uuid`
    /// 指回锚点，后续 append 自动以锚点为 parent 接续（旧错误条目保留在原始
    /// 位置，但不在活跃链上）。锚点不存在时报错。
    pub fn rewind_leaf(&mut self, uuid: &str) -> Result<(), TranscriptError> {
        if !self.items.iter().any(|i| i.uuid.as_deref() == Some(uuid)) {
            return Err(TranscriptError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("rewind 锚点 uuid 不存在: {uuid}"),
            )));
        }
        self.last_uuid = Some(uuid.to_string());
        self.updated_at_ms = now_millis();
        Ok(())
    }

    /// 追加一条轮次结束 result（落盘为 `result` item）。`uuid` 由调用方供给。
    pub fn append_result(&mut self, uuid: &str, result: &str) -> Result<String, TranscriptError> {
        self.append_result_with_usage(uuid, result, None, None)
    }

    /// 记录轮次结束（携带上下文占用快照；`usage` 为 None 时与 [`Self::append_result`] 等价）。
    ///
    /// `result` 为精确终态（`completed` / `interrupted` / `model_error` /
    /// `max_turns_exceeded`）；`subtype` 按 `result` 推导成功/失败大类：
    /// `completed`（及历史等价值 `success`）→
    /// `success`，其余 → `error`。`error` 为模型错误详情（provider 报文原文，
    /// 仅 `model_error` 终态随行；对齐 claude-code result item 的 `errors[]`）。
    pub fn append_result_with_usage(
        &mut self,
        uuid: &str,
        result: &str,
        usage: Option<TranscriptContextUsage>,
        error: Option<&str>,
    ) -> Result<String, TranscriptError> {
        let uuid = uuid.to_string();
        let subtype = if matches!(result, "completed" | "success") { "success" } else { "error" };
        let item = TranscriptItem {
            item_type: "result".into(),
            uuid: Some(uuid.clone()),
            parent_uuid: self.last_uuid.clone(),
            message: None,
            result: Some(result.to_string()),
            subtype: Some(subtype.into()),
            is_meta: Some(false),
            session_id: Some(self.session_id.clone()),
            agent_name: None,
            context_usage: usage,
            error: error.map(String::from),
            ts_ms: None,
        };
        self.append(item)?;
        Ok(uuid)
    }

    pub fn append(&mut self, mut item: TranscriptItem) -> Result<(), TranscriptError> {
        // 时间戳唯一打点：仅对未打点的 item 盖当前时间，fork 克隆等已带时间
        // 的既有 item 保留原值（历史事件时间不因跨文件复制而漂移）。
        if item.ts_ms.is_none() {
            item.ts_ms = Some(now_millis());
        }
        let line = item_to_line(&item)?;
        let persist = || -> Result<(), TranscriptError> {
            if let Some(parent) = self.path.parent() {
                fs::create_dir_all(parent).map_err(TranscriptError::Io)?;
            }
            let mut f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
                .map_err(TranscriptError::Io)?;
            f.write_all(line.as_bytes()).map_err(TranscriptError::Io)?;
            f.write_all(b"\n").map_err(TranscriptError::Io)?;
            Ok(())
        };
        if let Err(e) = persist() {
            // 落盘失败静默吞掉会丢会话历史，至少告警可见（遥测差距报告 P2-11）。
            tracing::warn!(
                path = %self.path.display(),
                error = %e,
                item_type = %item.item_type,
                "transcript 落盘失败"
            );
            return Err(e);
        }
        // 投影观察者通知（落盘成功后、入列前，item 尚未被 move）：先克隆观察者
        // 列表再逐个调用，回调期间不持有观察者锁；观察者内禁止再 append 本会话。
        let observers = self
            .observers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for observer in &observers {
            observer(&item);
        }
        self.last_uuid = item.uuid.clone();
        self.items.push(item);
        self.updated_at_ms = now_millis();
        Ok(())
    }

    /// 注册投影观察者（append 落盘成功后同步回调，见 [`ProjectionObserver`]）。
    ///
    /// 经内部可变性注册：调用方只需 `&Session`（或锁内的共享引用），无需
    /// `&mut`——与「server 侧 Session 恒在 `Arc<Mutex<>>` 之后」的装配形态对齐。
    pub fn add_observer(&self, observer: ProjectionObserver) {
        self.observers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(observer);
    }

    /// 从文件加载既有会话（按行还原 items 并重建血缘链）。
    pub fn load(path: &Path, workspace_root: &Path) -> Result<Self, TranscriptError> {
        let raw = fs::read_to_string(path).map_err(TranscriptError::Io)?;
        let mut items = Vec::new();
        let mut last_uuid = None;
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let item: TranscriptItem = serde_json::from_str(trimmed).map_err(TranscriptError::Json)?;
            if item.uuid.is_some() {
                last_uuid = item.uuid.clone();
            }
            items.push(item);
        }
        let session_id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string();
        Ok(Self {
            version: SESSION_VERSION,
            session_id,
            created_at_ms: now_millis(),
            updated_at_ms: now_millis(),
            workspace_root: workspace_root.to_path_buf(),
            items,
            path: path.to_path_buf(),
            last_uuid,
            observers: Arc::new(Mutex::new(Vec::new())),
        })
    }

    /// 按外部指定的会话 id 打开或新建会话（load-or-create，幂等续写）。
    ///
    /// 与随机 id 的 [`Session::start`] 不同，本入口固定 id：文件存在则加载并
    /// 继续追加（血缘链延续），不存在则以该 id 新建——同身份子代理跨 run
    /// 复用同一 JSONL 的落点。`session_id` 须为文件名安全的非空 id（禁止路径
    /// 分隔符与 `..`），防止拼接逃逸 `store_dir`。
    pub fn open_or_start(
        store_dir: &Path,
        workspace_root: &Path,
        session_id: &str,
    ) -> Result<Self, TranscriptError> {
        validate_session_id(session_id)?;
        let path = store_dir.join(format!("{session_id}.jsonl"));
        if path.exists() {
            return Self::load(&path, workspace_root);
        }
        let now = now_millis();
        Ok(Self {
            version: SESSION_VERSION,
            session_id: session_id.to_string(),
            created_at_ms: now,
            updated_at_ms: now,
            workspace_root: workspace_root.to_path_buf(),
            items: Vec::new(),
            path,
            last_uuid: None,
            observers: Arc::new(Mutex::new(Vec::new())),
        })
    }

    /// 叶子消息 uuid 集合：即「无子节点」的 items（没有其它 item 的 `parent_uuid` 指向它）。
    ///
    /// 叶子计算：收集所有被引用的 `parent_uuid`，未被引用的 uuid 即 terminal。
    /// 叶子常作为 resume 锚点。
    pub fn leaf_uuids(&self) -> Vec<String> {
        let mut has_child = std::collections::HashSet::new();
        for item in &self.items {
            if let Some(p) = &item.parent_uuid {
                has_child.insert(p.clone());
            }
        }
        self.items
            .iter()
            .filter_map(|item| item.uuid.clone())
            .filter(|u| !has_child.contains(u))
            .collect()
    }

    /// 从叶子沿 `parent_uuid` 回走至根，重建有序血缘链。
    ///
    /// - 返回从根到叶子的有序 `&TranscriptItem` 列表。
    /// - 含环检测：遇环即中断，避免死循环。
    /// - 若 `leaf_uuid` 不在会话中，返回空列表。
    pub fn chain_from_leaf(&self, leaf_uuid: &str) -> Vec<&TranscriptItem> {
        let by_uuid: std::collections::HashMap<&str, &TranscriptItem> = self
            .items
            .iter()
            .filter_map(|i| i.uuid.as_deref().map(|u| (u, i)))
            .collect();
        let mut chain: Vec<&TranscriptItem> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut current = by_uuid.get(leaf_uuid).copied();
        while let Some(item) = current {
            if !seen.insert(item.uuid.clone().unwrap_or_default()) {
                break; // 环检测
            }
            chain.push(item);
            current = item
                .parent_uuid
                .as_deref()
                .and_then(|p| by_uuid.get(p).copied());
        }
        chain.reverse();
        chain
    }
}

/// 会话存储 — 负责解析数据目录、project-dir、会话文件路径。
#[derive(Debug, Clone)]
pub struct SessionStore {
    /// `~/.ava-ai`（或 `AVA_HOME`）。
    pub data_dir: PathBuf,
    /// `projects/<project-dir>`。
    pub store_dir: PathBuf,
    /// 绑定工作目录。
    pub workspace_root: PathBuf,
}

impl SessionStore {
    /// 显式指定数据目录构造（测试/宿主注入用，避免依赖进程全局环境变量）。
    ///
    /// 过渡形态（进程级解析，P6 已收口）：委托 [`Self::in_partition`]。
    #[deprecated(
        note = "P6 去进程级全局化：请改用 SessionStore::in_partition(&UserPartition, ..)"
    )]
    #[allow(deprecated)]
    pub fn new(data_dir: impl Into<PathBuf>, workspace_root: impl AsRef<Path>) -> Result<Self, TranscriptError> {
        let data_dir = data_dir.into();
        Self::in_partition(&UserPartition::from_current(&data_dir), workspace_root)
    }

    /// 显式分区构造（去进程级化目标形态）：存储路径由 `partition` 派生，
    /// 分区归属由调用方显式传入（登录/切号不再影响已构造的存储）。
    pub fn in_partition(
        partition: &UserPartition,
        workspace_root: impl AsRef<Path>,
    ) -> Result<Self, TranscriptError> {
        let canon = canonical_workspace_root(workspace_root.as_ref());
        let store_dir = partition.projects().join(project_dir_for(&canon));
        Ok(Self {
            data_dir: partition.data_dir().to_path_buf(),
            store_dir,
            workspace_root: canon,
        })
    }

    /// 从工作目录构建存储（端点：`AVA_HOME` 或 `~/.ava-ai`，项目目录按指纹隔离）。
    ///
    /// 过渡形态（进程级解析，P6 已收口）：委托 [`Self::in_partition`]。
    #[deprecated(
        note = "P6 去进程级全局化：请改用 SessionStore::in_partition(&UserPartition, ..)"
    )]
    #[allow(deprecated)]
    pub fn from_cwd(workspace_root: impl AsRef<Path>) -> Result<Self, TranscriptError> {
        Self::in_partition(&UserPartition::from_current(&data_dir()), workspace_root)
    }

    /// 总管家（butler）会话存储（设计
    /// `docs/design/ava-super-agent-butler-design.md` §5.8）：transcript 落
    /// 保留目录 `projects/_butler/`，不参与工作区指纹哈希；`workspace_root`
    /// 取 `<data_dir>/butler` 虚拟根（跨工作空间，仅作 transcript 相对路径
    /// 与会话级资源隔离基准，create 与懒恢复两条路径均经此构造保证一致）。
    ///
    /// 过渡形态（进程级解析，P6 已收口）：委托 [`Self::butler_in`]。
    #[deprecated(
        note = "P6 去进程级全局化：请改用 SessionStore::butler_in(&UserPartition)"
    )]
    #[allow(deprecated)]
    pub fn butler(data_dir: impl Into<PathBuf>) -> Result<Self, TranscriptError> {
        let data_dir = data_dir.into();
        Self::butler_in(&UserPartition::from_current(&data_dir))
    }

    /// butler 显式分区构造（去进程级化目标形态）：路径由 `partition` 派生。
    ///
    /// 语义同 [`Self::butler`]：transcript 落 `projects/_butler/`，不参与
    /// 工作区指纹哈希。
    pub fn butler_in(partition: &UserPartition) -> Result<Self, TranscriptError> {
        let data_dir = partition.data_dir().to_path_buf();
        let workspace_root = canonical_workspace_root(&data_dir.join("butler"));
        // butler 会话随显式传入的分区（同 [`Self::in_partition`]）。
        let store_dir = partition.projects().join(BUTLER_PROJECT_DIR);
        Ok(Self {
            data_dir,
            store_dir,
            workspace_root,
        })
    }

    /// 创建或恢复一个会话。
    ///
    /// 若 `resume` 为 `true` 且存在最新会话，则加载并继续追加（血缘延续）；
    /// 否则新开会话。
    pub fn session(&self, resume: bool) -> Result<Session, TranscriptError> {
        if resume {
            if let Some(latest) = self.latest()? {
                return Ok(latest);
            }
        }
        Session::start(&self.store_dir, &self.workspace_root)
    }

    /// 列出该工作目录下所有会话 id，按「创建时间、会话序号」倒序（最新在前）。
    ///
    /// 排序依据会话 id 中内嵌的时间戳/序号，不依赖文件 mtime（避免毫秒/纳秒粒度
    /// 相同导致的抖动）。
    pub fn list_ids(&self) -> Result<Vec<String>, TranscriptError> {
        if !self.store_dir.exists() {
            return Ok(Vec::new());
        }
        let mut ids: Vec<(String, u64, u64)> = Vec::new();
        for entry in fs::read_dir(&self.store_dir).map_err(TranscriptError::Io)? {
            let entry = entry.map_err(TranscriptError::Io)?;
            let p = entry.path();
            if p.extension().and_then(|s| s.to_str()) == Some("jsonl") {
                let id = p.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
                if let Some((ts, seq)) = id_order(&id) {
                    ids.push((id, ts, seq));
                }
            }
        }
        ids.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)));
        Ok(ids.into_iter().map(|(id, _, _)| id).collect())
    }

    /// 最新会话（按文件名时间戳）。
    pub fn latest(&self) -> Result<Option<Session>, TranscriptError> {
        let ids = self.list_ids()?;
        let id = match ids.into_iter().next() {
            Some(id) => id,
            None => return Ok(None),
        };
        let path = self.store_dir.join(format!("{id}.jsonl"));
        Session::load(&path, &self.workspace_root).map(Some)
    }

    /// 按 id 加载会话。
    pub fn load(&self, session_id: &str) -> Result<Session, TranscriptError> {
        let path = self.store_dir.join(format!("{session_id}.jsonl"));
        Session::load(&path, &self.workspace_root)
    }
}

/// 解析用户数据目录：`AVA_HOME` 优先，否则用户主目录下的 `.ava-ai`。
pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var(DATA_DIR_ENV) {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    home_dir().join(USER_DIR_NAME)
}

/// 用户主目录（跨平台）。
pub fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 规范化工作目录根：与 `SessionStore` 保持完全一致（canonicalize），
/// 保证 settings / transcript 落在同一个 `<project-dir>` 下。
///
/// Windows `canonicalize` 产物为 verbatim 形式（`\\?\C:\dir`）：会话元数据
/// `workspace_path`、工作空间注册表 `path` 等以此形态回流 UI 时会显示
/// `\\?\E:\...`，与用户输入 `E:/Ava-test3` 不一致（UX 报告缺陷⑥）。两种形态
/// 对文件系统操作完全等价，统一剥离 verbatim 前缀，落盘与展示均为可读形态。
pub fn canonical_workspace_root(workspace_root: &Path) -> PathBuf {
    let canon = workspace_root
        .canonicalize()
        .unwrap_or_else(|_| workspace_root.to_path_buf());
    PathBuf::from(strip_verbatim_prefix(&canon.to_string_lossy()))
}

/// 由工作目录派生 project-dir：dsh 兼容的可读键（见 [`project_key`]），
/// 确定性、按目录隔离，且人工可直接辨识对应工作区（不再使用哈希后缀）。
///
/// 输入先经 [`strip_verbatim_prefix`] 规范化：`SessionStore` 等调用方传入的
/// 是 `canonicalize` 产物（Windows 下带 `\\?\` 前缀），不剥离会把 `?` 转义进
/// 键内（`--~003F-…--`），与用户可见路径不一致。
pub fn project_dir_for(workspace_root: &Path) -> String {
    project_key(&strip_verbatim_prefix(&workspace_root.to_string_lossy()))
}

/// butler（总管家）会话 transcript 保留项目目录名：不参与工作区指纹哈希，
/// 经 [`SessionStore::butler`] 使用（设计
/// `docs/design/ava-super-agent-butler-design.md` §5.8）。
pub const BUTLER_PROJECT_DIR: &str = "_butler";

/// 剥离 Windows verbatim 前缀（`canonicalize` 产物）：`\\?\UNC\server\share`
/// → `\\server\share`，`\\?\C:\dir` → `C:\dir`；非 verbatim 输入原样返回。
pub fn strip_verbatim_prefix(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    path.strip_prefix(r"\\?\")
        .map(str::to_string)
        .unwrap_or_else(|| path.to_string())
}

/// 工作区路径 → 可读目录键（与 dsh `projectKey` 逐行为一致）：
///
/// - `/` `\` `:` 视为分隔符，连续分隔折叠为单个 `-`；
/// - `A-Za-z0-9._-` 原样保留；
/// - 其余字符（含 `~`）转义为 `~XXXX`（大写 4 位十六进制 UTF-16 码元）；
/// - 去除首部 `-`（全空回退 `"root"`），截断 251 字符，最后以 `--` 前后包裹。
///
/// 例：`C:\workspace\demo` → `--C-workspace-demo--`。
pub fn project_key(cwd: &str) -> String {
    assert!(!cwd.is_empty(), "cannot encode an empty project path");
    let mut readable = String::with_capacity(cwd.len() + 8);
    let mut separator_run = false;
    for unit in cwd.encode_utf16() {
        if matches!(unit, 0x2F | 0x5C | 0x3A) {
            if !separator_run {
                readable.push('-');
            }
            separator_run = true;
        } else if matches!(
            unit,
            0x2D | 0x2E | 0x30..=0x39 | 0x41..=0x5A | 0x5F | 0x61..=0x7A
        ) {
            readable.push(unit as u8 as char);
            separator_run = false;
        } else {
            readable.push_str(&format!("~{unit:04X}"));
            separator_run = false;
        }
    }
    let slug: String = readable.trim_start_matches('-').to_string();
    let slug = if slug.is_empty() { "root".to_string() } else { slug };
    // 键内容恒为 ASCII（安全字符 + ~XXXX 转义），按字符截断与 dsh 的
    // UTF-16 截断等价；251 留出包裹符后仍在单组件长度限制内。
    format!("--{}--", slug.chars().take(251).collect::<String>())
}

/// 稳定散列（FNV 变体），用于工作目录指纹。
pub fn fingerprint(input: &Path) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn item_to_line(item: &TranscriptItem) -> Result<String, TranscriptError> {
    serde_json::to_string(item).map_err(TranscriptError::Json)
}

/// 反扫会话 JSONL，返回最后一条 `notice` item（`subtype` 匹配）的 payload 文本
/// （阶段 D 事件化投影原语：goal/todo 等事件型 notice 的 last-write-wins 读取
/// 侧）。血缘无关（`parent_uuid: None` 的独立锚点也参与投影）；文件不存在或
/// 无匹配记录返回 `None`（= 空流，seed 判据）。
pub fn last_notice_payload(transcript_path: &Path, subtype: &str) -> Option<String> {
    let raw = std::fs::read_to_string(transcript_path).ok()?;
    let mut last: Option<String> = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(item) = serde_json::from_str::<TranscriptItem>(trimmed) else {
            continue;
        };
        if item.item_type != "notice" || item.subtype.as_deref() != Some(subtype) {
            continue;
        }
        if let Some(TranscriptBlock::Text { text }) =
            item.message.as_ref().and_then(|m| m.content.first().cloned())
        {
            last = Some(text);
        }
    }
    last
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 生成一条 transcript 条目 uuid（`ava-<ms>-<n:06x>`，进程内计数器保证唯一）。
///
/// 生成点唯一化契约（RFC 事件↔transcript 同源化 §3 / R2）：uuid 由**调用方**
/// 在事件发射点生成后随事件携带，`append_*` 家族只消费传入 uuid 落盘——
/// 引擎侧「持久事件 ↔ transcript 条目」两侧因此同 uuid；无事件伴随的直落点
/// （server/cli）就地调用本函数生成。同会话 JSONL 文件内唯一（fork 跨文件
/// 克隆 uuid 是既定行为，见 RFC v1.1 §8.2）。
pub fn next_uuid() -> String {
    let n = SESSION_ID_COUNTER.fetch_add(1, Ordering::SeqCst);
    format!("ava-{}-{n:06x}", now_millis())
}

fn generate_session_id(now: u64) -> String {
    format!("{now:#x}-{:08x}", SESSION_ID_COUNTER.fetch_add(1, Ordering::SeqCst))
}

/// 预生成一个会话 id（纯内存，不触盘）。butler 三段式派发的预留步骤用：
/// roster 先以此 id 落盘 flush，随后创建会话经 [`Session::with_session_id`]
/// 采用同一 id——崩溃时台账中的孤儿 id 可被对账识别（id 永不复用）。
pub fn pregenerate_session_id() -> String {
    generate_session_id(now_millis())
}

/// 从会话 id（`0x<ts>-<seq>`）解析排序键 `(ts, seq)`。
fn id_order(id: &str) -> Option<(u64, u64)> {
    let (ts, seq) = id.split_once('-')?;
    let ts_hex = ts.strip_prefix("0x")?;
    let ts = u64::from_str_radix(ts_hex, 16).ok()?;
    let seq = u64::from_str_radix(seq, 16).ok()?;
    Some((ts, seq))
}

/// 会话 id 须为文件名安全的非空 id（禁止路径分隔符与 `..`），
/// 防止拼接逃逸 `store_dir`。
pub(crate) fn validate_session_id(session_id: &str) -> Result<(), TranscriptError> {
    if session_id.is_empty()
        || session_id.contains(['/', '\\', ':'])
        || session_id.contains("..")
    {
        return Err(TranscriptError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("非法会话 id（须为文件名安全的非空 id）：{session_id}"),
        )));
    }
    Ok(())
}

/// 读取一个会话的全部内容块（按行解析，供测试/预览）。
pub fn read_items(path: &Path) -> Result<Vec<TranscriptItem>, TranscriptError> {
    let f = fs::File::open(path).map_err(TranscriptError::Io)?;
    let reader = BufReader::new(f);
    let mut items = Vec::new();
    for line in reader.lines() {
        let line = line.map_err(TranscriptError::Io)?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        items.push(serde_json::from_str(trimmed).map_err(TranscriptError::Json)?);
    }
    Ok(items)
}

/// 错误类型。
#[derive(Debug)]
pub enum TranscriptError {
    Io(std::io::Error),
    Json(serde_json::Error),
}

impl std::fmt::Display for TranscriptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TranscriptError::Io(e) => write!(f, "io: {e}"),
            TranscriptError::Json(e) => write!(f, "json: {e}"),
        }
    }
}

impl std::error::Error for TranscriptError {}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
