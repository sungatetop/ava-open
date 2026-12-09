//! 会话投影契约：transcript 事件流之上的纯同步折叠单元定义。
//!
//! 对齐 dsh session-projection 的三方拆分——**领域只写 fold、框架独占驱动、
//! 消费方只读快照**：投影实现方（本文件 `SessionProjection` 的 impl）只描述
//! 「如何从 [`TranscriptItem`] 折叠出某个派生视图」；驱动器（ava-server
//! `session_projection`）独占「何时折叠」（append 观察者 + 水合重放）；
//! 消费方（HTTP 端点 / ws）只读视图快照，不接触事件流。
//!
//! 设计不变量：
//! - **事实源唯一**：投影只从 `TranscriptItem` 折叠，禁止从其他投影输出再折叠；
//! - **whole-value**：携带完整变更后状态的事件（如 `context_usage` 三元组）
//!   直接整体替换投影状态，不做增量合并；
//! - **纯同步折叠**：`apply` 无 IO、无异步，水位与快照读取零锁竞争。

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

use super::{Session, TranscriptItem};

/// 投影键封闭枚举：一个会话内每种投影恰有一个实例（键即身份）。
///
/// 保持封闭（非 trait 常量字符串）：驱动器与未来缓存层穷尽 `match`，
/// 新增投影时编译期强制处理所有分支。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectionKey {
    /// 上下文占用快照（折叠 result item 的 whole-value usage 三元组）。
    ContextUsage,
    /// 轮次与 token 累积统计（goal 资源闸门输入，Phase 2 落地）。
    TurnStats,
}

/// 投影观察者：append 落盘成功后的同步回调（驱动器在此折叠新事件）。
///
/// 观察者约束：回调发生时 `Session::append` 已持写锁，回调内**禁止**再
/// append 同一会话（重入死锁）；实现应纯同步且不阻塞（逐事件调用）。
pub type ProjectionObserver = Arc<dyn Fn(&TranscriptItem) + Send + Sync>;

/// 会话不可变头（投影 `init` 的输入）。
///
/// 携带投影初始化可能需要的会话级元信息；当前投影均不消费，仅为
/// 契约完备性预留（避免未来加字段时破坏 trait 签名）。`Default`
/// 供测试/冷读占位（无真值场景）。
#[derive(Debug, Clone, Default)]
pub struct SessionHeader {
    pub session_id: String,
    pub created_at_ms: u64,
    pub workspace_root: String,
}

impl SessionHeader {
    /// 从既有会话提取（装配期构造驱动器时调用）。
    pub fn from_session(session: &Session) -> Self {
        Self {
            session_id: session.session_id.clone(),
            created_at_ms: session.created_at_ms,
            workspace_root: session
                .workspace_root
                .to_string_lossy()
                .to_string(),
        }
    }
}

/// 会话投影单元契约：从 transcript 事件流折叠出一个派生视图。
///
/// 实现方预期：一个投影 = 一种派生视图的折叠规则；`State` 为折叠中间态
/// （可序列化，供未来落盘缓存与版本迁移），`View` 为消费方快照（`PartialEq`
/// 供驱动器做发布抑制——状态未变即不重复推送）。全同步签名保证折叠可在
/// 任意同步上下文执行（append 观察者、冷读重放）。
pub trait SessionProjection {
    /// 投影身份键（封闭枚举，见 [`ProjectionKey`]）。
    const KEY: ProjectionKey;
    /// 状态 schema 版本：未来 State 结构变更时 bump，缓存按版本判定重放。
    const STATE_VERSION: u32;
    /// 折叠中间态。
    type State: Serialize + DeserializeOwned + PartialEq + Clone + Default;
    /// 消费方视图快照。
    type View: Serialize + DeserializeOwned + PartialEq;

    /// 从会话头初始化折叠状态（冷读重放的起点）。
    fn init(header: &SessionHeader) -> Self::State;

    /// 折叠单条事件（纯同步、whole-value 语义，由实现方保证幂等可重放）。
    fn apply(state: &mut Self::State, item: &TranscriptItem);

    /// 产出消费方视图快照。
    fn view(state: &Self::State) -> Self::View;
}

/// 投影快照（baseline）：消费方连接建立时的全投影整体值 + 水位。
///
/// ws 下发（`projection_baseline` 帧）后，消费方仅接受 `as_of_seq` 更大的
/// [`ProjectionDelta`]——订阅先于快照读取的缓冲窗口内，陈旧 delta 按水位
/// 丢弃，读数不回退。`values` 键序确定（BTreeMap），无值投影序列化为 null。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProjectionSnapshot {
    /// 快照水位：基线折叠处的 transcript 行数。
    pub as_of_seq: u64,
    /// 各投影整体值（键 = [`ProjectionKey`] snake_case）。
    pub values: BTreeMap<ProjectionKey, serde_json::Value>,
}

/// 投影增量（delta）：单键 whole-value 变更 + 水位。
///
/// 驱动器折叠 append 事件后产出（发布抑制——视图未变的键不产出）；消费方
/// 按 `as_of_seq > 已应用水位` 判定新鲜度，陈旧增量直接丢弃。
#[derive(Debug, Clone, Serialize)]
pub struct ProjectionDelta {
    /// 变更的投影键。
    pub key: ProjectionKey,
    /// delta 水位（折叠该事件后的 transcript 行数）。
    pub as_of_seq: u64,
    /// 变更后整体值（`None` 状态序列化为 null）。
    pub value: serde_json::Value,
}

#[cfg(test)]
#[path = "projection_tests.rs"]
mod tests;
