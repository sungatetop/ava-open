//! 会话域数据类型定义（DTO / 请求结构）。
//!
//! 从 [`crate::sessions`] 拆出的纯数据定义：无 IO、无业务行为。经
//! `pub use` 在 `crate::sessions` 下原路径 re-export，外部引用路径不变。

use serde::{Deserialize, Serialize};

/// 消息提交结果（[`SessionsManager::send`] 路径）：新回合启动 or turn 内插话入队
/// （对齐 codex `TurnInputSubmission` 的 `Started / Steered`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendOutcome {
    /// 启动了新回合。
    Started,
    /// 回合进行中，消息已作为插话入队（对齐 codex `Steered`）。
    /// `item_id` 为 steering 队列条目 id（供撤回/编辑定位）。
    Queued { item_id: String },
    /// 强推受理（设计 §三 Force）：当前回合已取消，输入暂存待 run 收尾由宿主
    /// 拉起新回合消费（消息将以完整 user item 落盘，非插话语义）。
    Forced,
}

/// 会话信息（对外 DTO）。
#[derive(Debug, Clone, Serialize)]
pub struct SessionInfo {
    pub id: String,
    pub title: String,
    pub workspace_id: String,
    pub workspace_path: String,
    pub session_type: String,
    pub updated_at: String,
    /// 会话绑定的广场智能体（None = 默认主智能体），供会话列表回显徽标。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    /// 会话内模型选择（`{provider}:{model_id}`；None = 跟随全局默认），供前端
    /// 切会话时恢复选择器。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_selection: Option<String>,
    /// 归档时间（毫秒时间戳字符串；None = 未归档）。
    ///
    /// 对齐 dsh 的 `archivedSessionIds`：归档只写标记，不删 transcript、不动
    /// 工作空间账本，因此可随时恢复。物理删除只允许对已归档会话执行。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
}

/// 会话消息（映射到前端 `Message` 结构）。
#[derive(Debug, Clone, Serialize)]
pub struct MessageDto {
    pub id: String,
    pub role: String,
    pub content: String,
    pub timestamp: String,
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_status: Option<String>,
    /// 工具调用 id（ToolResult 块的 tool_use_id，与 live 事件 call_id 同源）；
    /// 前端 upsert 合并按 call_id 复用运行行。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_args: Option<serde_json::Value>,
    /// 子智能体消息（task/swarm/worker 工具结果的展开信息，含 sidechain 历史反查）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subagent: Option<SubagentDto>,
    /// 系统通知（上下文压缩等），对齐 openworker 的 `notice` item。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<NoticeDto>,
    /// 用户消息携带的附件（图片/文件），用于历史回读展示。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentMetaDto>,
    /// 工具结果携带的图片（data URL，结构化落盘自 ToolResult.images），供前端渲染缩略块。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    /// 本回合应答智能体显示名（仅 user 消息携带，落盘时定格；None = 主智能体/旧数据）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    /// 分叉版本元数据（存量历史分叉的消息携带；None = 版本 1 / 无分叉）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<BranchMetaDto>,
    /// 发送者显示名（群聊/团队场景归属；主会话 None）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender: Option<String>,
    /// 团队成员轮次（团队消息携带，与实时事件 turn 同源；主会话 None）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team_turn: Option<u64>,
    /// goal 自动续跑轮次号（`TranscriptSource::Goal.round`；None = 用户消息）。
    /// 前端据此把该条 user 消息渲染为「继续目标」卡片而非普通气泡。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_round: Option<u32>,
}

/// 分叉版本元数据（旧版 regenerate 产生的存量分叉；由 `messages()` 按血缘分叉
/// 计算，live 与历史回读同构）。
#[derive(Debug, Clone, Serialize)]
pub struct BranchMetaDto {
    /// 版本号（1 起，按分叉时间序；1 = 最初版本）。
    pub index: u32,
    /// 版本总数（锚点的直接子节点数）。
    pub count: u32,
    /// 分叉锚点 uuid（最后一条非 meta 用户 item）。
    pub root: String,
}

/// 附件元信息 DTO（映射到前端 `Attachment`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentMetaDto {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// MIME 类型（image/* / video/* / audio/* 等）。
    pub r#type: String,
}

/// 发送请求中的附件描述（前端上传/选择后随消息提交）。
#[derive(Debug, Clone, Deserialize)]
pub struct AttachmentInput {
    pub name: String,
    /// 本地文件路径（桌面端同一机器，后端直接读取）。
    pub path: String,
    /// MIME 类型（image/* / video/* / application/pdf 等）。
    pub r#type: String,
}

/// 发送请求中的 mention（@提及 / #技能 / #插件）。
#[derive(Debug, Clone, Deserialize, Default)]
pub struct MentionInput {
    /// 提及类型：`agent_id`（专家智能体）、`skill`（技能）或 `plugin`（插件/插件技能）。
    #[serde(default)]
    pub r#type: String,
    /// 显示名。
    #[serde(default)]
    pub name: String,
    /// 实体 ID（agent_type / 技能名 / 插件 token，如 `pluginId` 或 `pluginId:skillName`）。
    #[serde(default)]
    pub id: String,
}

/// 系统通知 DTO（上下文压缩 / 中断 / 模型切换等）。
#[derive(Debug, Clone, Serialize)]
pub struct NoticeDto {
    /// 通知类型：`compacted` / `interrupted` / `model_switch` 等。
    pub kind: String,
    /// 通知文案。
    pub text: String,
}

/// 子智能体消息 DTO。
#[derive(Debug, Clone, Serialize)]
pub struct SubagentDto {
    /// 子智能体唯一标识（sidechain transcript 的 session_id）。
    pub agent_id: String,
    /// 子智能体类型（general-purpose / explore / worker / swarm）。
    pub label: String,
    /// 子智能体最终结果。
    pub result: String,
    /// 子智能体完整消息流（sidechain transcript 内容，供前端展开查看）。
    /// 复用主会话 `MessageDto`：与主智能体共用 `item_to_message` 同源映射，
    /// 保证渲染字段（tool_status / tool_args / thinking / attachments）零丢失。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<MessageDto>,
}

/// 会话元信息（持久化到 `sessions_meta.json`）。
///
/// **纯派生缓存**（对齐 dsh「磁盘即真相」）：会话的存在性由
/// `projects/**/*.jsonl` 的 transcript 文件决定，本结构只承载展示层信息
/// （标题、工作空间、更新时间等）。缓存损坏/丢失时由
/// `SessionService::rebuild_meta_from_transcripts` 从文件扫描重建，最坏情况
/// 只丢标题（降级为「新会话」），不会丢会话本身。
///
/// 归档状态**不在**本结构内：它是用户意图（必须持久且不可重建），独立存放于
/// `sessions_archive.json`（对齐 dsh 的 `archivedSessionIds`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct SessionMeta {
    pub(super) title: String,
    pub(super) workspace_id: String,
    pub(super) workspace_path: String,
    pub(super) session_type: String,
    pub(super) updated_at: String,
    /// 会话绑定的广场智能体（None = 默认主智能体 Ava）。
    /// `#[serde(default)]` 保证旧 sessions_meta.json 无损兼容。
    #[serde(default)]
    pub(super) agent_type: Option<String>,
    /// 会话内模型选择（`{provider}:{model_id}` 全量 id；None = 跟随全局默认）。
    /// `#[serde(default)]` 照 `agent_type` 先例保证旧 sessions_meta.json 无损兼容。
    #[serde(default)]
    pub(super) model_selection: Option<String>,
    /// 派发来源会话（butler worker 标记，设计 D3/§5.3.1；None = 用户手动创建）。
    /// `#[serde(default)]` 保证旧 sessions_meta.json 无损兼容。
    #[serde(default)]
    pub(super) parent_session_id: Option<String>,
}

/// 会话派发归属快照（butler 重启对账 §5.3.1 的权威输入）。
///
/// 仅含落盘 meta 的会话：lazy creation 未转正的会话重启后不存在，
/// 天然缺席（与「进程在此之前重启 = 会话从未存在」语义一致）。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DelegationSnapshot {
    /// 派发来源会话 id（None = 用户手动创建）。
    pub parent_session_id: Option<String>,
    pub title: String,
    pub workspace_path: String,
    /// 最后更新时间（漏账补登记时退化为 `created_at`）。
    pub updated_at: String,
}

/// 会话持久化时机（lazy creation，对齐 dsh session-persistence-jsonl 的
/// unmaterialized 语义）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SessionMaterialization {
    /// 创建即落盘：JSONL 起始 notice + meta 立即写入。程序化会话
    /// （渠道/任务/群聊/团队成员/a2a）创建即有消息或绑定在途，走此档。
    OnCreate,
    /// 首条消息落盘：创建仅登记进程内 pending 元信息（零磁盘足迹），首次发送
    /// 成功开跑时转正；进程在此之前重启 = 会话从未存在。交互会话（前端新建）专用。
    OnFirstSend,
}

/// 工具注册表作用域。
///
/// 区分普通会话、智能体团队成员与群聊唤起会话：后两者作为**对等主智能体**运行，
/// 不注入 goal 工具与子 Agent 编排工具（swarm/task/worker），避免与团队协作/群聊
/// 机制混淆及无人值守回合下的误用；场景专属工具（团队 `team_task_*` / 群聊
/// `SendGroupMessage` 等）一律由调用方经 `additional_tools` 注入，`SessionService`
/// 不感知其语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RegistryScope {
    /// 普通会话（完整工具集，含 goal 与子 Agent 编排）。
    Session,
    /// 智能体团队成员（排除 goal 与子 Agent 编排工具）。
    TeamMember,
    /// 群聊唤起会话（排除 goal 与子 Agent 编排工具；群工具经 additional_tools 注入）。
    GroupChat,
}

/// 会话删除的许可模式（区分用户两段式删除与系统内部清理）。
///
/// 用户发起的删除必须走「先归档、再彻底删除」两段式防误删；系统内部清理
/// （编排节点清空）没有用户数据可误删，不经归档直接删除。
///
/// 两种模式都**不直接抹掉 transcript**：文件先移入 `<data_dir>/trash/`，
/// 由启动期 GC 按保留期清理（对齐 dsh「不提供物理删除」的保守取向，同时
/// 保留用户显式彻底删除的能力）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeleteMode {
    /// 用户发起：仅允许已归档会话（对齐 dsh 两段式）。
    ArchivedOnly,
    /// 系统内部清理：绕过归档前置校验，直接删除。
    Internal,
}

/// 繁忙会话的占用来源：`GET /running` 的 `session_phases` 值（§9-2 压缩态刷新
/// 自愈——前端据 `compacting` 区分「压缩中」与「回合进行中」，前者不恢复 isLoading）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BusyKind {
    /// 回合进行中。
    Turn,
    /// 常驻 run 空闲边界：本轮已收口（AgentEnd 已发）、run 挂起等待下一次投递。
    /// 语义是「run 存活但无进行中回合」：`running_sessions` 不导出（权威运行态
    /// 只认 turn/compacting——否则刷新恢复会把空闲常驻误报为「思考中」占位）；
    /// `start_run` 投递分支与 Turn 同路（入 next-turn 排队，内核唤醒续轮时恢复
    /// [`BusyKind::Turn`]）。由 `on_run_boundary` 钩子在空闲边界降级，`RunCleanupGuard`
    /// drop（run 整体收口 / panic / 取消）兜底移除。
    ResidentIdle,
    /// 手动压缩进行中。
    Compacting,
}

impl BusyKind {
    /// 是否阻塞用户手动操作（压缩 / 重试 / 分支）：权威运行态只认 turn /
    /// compacting，常驻空闲（run 存活但无进行中回合）不阻塞——与
    /// `SessionRuntime::running_sessions` 的导出过滤同口径，避免常驻会话在
    /// 任何一轮收口后恒定 400（缺陷：压缩/重试/分支被误判「会话正忙」）。
    pub(crate) fn blocks_manual_action(self) -> bool {
        !matches!(self, BusyKind::ResidentIdle)
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            BusyKind::Turn => "turn",
            BusyKind::ResidentIdle => "idle",
            BusyKind::Compacting => "compacting",
        }
    }
}
