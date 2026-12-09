//! ReminderBus：状态型系统提醒的统一注入管线。
//!
//! 设计见 `docs/ava-harness/design/ava-system-reminder-injection-design.md`。职责：turn
//! 边界轮询各 [`ReminderSource`] → digest 去重 → 字节预算截断 → 统一经
//! [`crate::tools::wrap_system_reminder`] 包裹 → 产出带 `meta` 标记的
//! [`UserMessage`]（模型可见、照常落盘、展示侧过滤不渲染）。
//!
//! 两类注入物中只有**状态型**（状态变更驱动，digest 去重）经 bus；随行型
//! （mention/page/media，随用户输入一次性、永不去重）由 run 装配侧直接产出
//! meta 消息，不经 bus。

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use crate::tools::{render_baseline_body, wrap_system_reminder, ReminderPhase};
use futures_util::future::BoxFuture;

use crate::message::AgentMessage;

/// 提醒类别。声明顺序即预算截断优先级（越靠前越重要，超预算先丢弃靠后的）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ReminderKind {
    /// 工作区指令（全局 + 项目 AGENTS.md 链）。
    Instructions,
    /// 记忆索引（`MEMORY.md` 行）。
    Memory,
    /// 可用技能目录。
    Skills,
    /// goal 上下文（`<active-goal>` 块）。
    Goal,
    /// plan 模式指令。
    Plan,
    /// directive 模式（swarm 等）激活/解除。
    Mode,
    /// 上下文占用跨阈值档位（ContextBudget 边沿通知，非基线型）。
    Context,
    /// todo 快照变更。
    Todo,
}

impl ReminderKind {
    /// 截断告警与调试用的稳定标识。
    pub fn as_str(&self) -> &'static str {
        match self {
            ReminderKind::Instructions => "instructions",
            ReminderKind::Memory => "memory",
            ReminderKind::Skills => "skills",
            ReminderKind::Goal => "goal",
            ReminderKind::Plan => "plan",
            ReminderKind::Mode => "mode",
            ReminderKind::Context => "context",
            ReminderKind::Todo => "todo",
        }
    }
}

/// 一条待注入的系统提醒。body 为裸文本（不自包），由管线统一包裹。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reminder {
    pub kind: ReminderKind,
    pub body: String,
    /// 变更判别：`Some` 时与已注入的 (kind, digest) 相同则跳过（对齐 dsh
    /// 「路径+digest 未变绝不重复注入」）；`None` 表示每次 turn 都注入。
    pub digest: Option<String>,
}

impl Reminder {
    /// 状态型提醒便捷构造。
    pub fn state(kind: ReminderKind, digest: Option<String>, body: impl Into<String>) -> Self {
        Self {
            kind,
            digest,
            body: body.into(),
        }
    }
}

/// 状态型提醒源（宿主经 `prepare_step` 钩子组合注入）。
///
/// 实现方在装配时捕获会话上下文（goal store、todo 快照、模式状态等），每次
/// 调用返回**当前待注入提醒快照**；「已注入」去重状态由总线按
/// [`Reminder::digest`] 统一持有，source 无需自行记忆，也不自行包裹（包裹、
/// 排序与预算均归总线）。
pub type ReminderSource = Arc<dyn Fn() -> BoxFuture<'static, Vec<Reminder>> + Send + Sync>;

/// 提醒总线：汇聚 source、digest 去重、字节预算截断，产出 meta 用户消息。
///
/// 去重集合存活于整个 bus 生命周期（会话级）；压缩后的基线补齐依赖 source
/// 以新 digest 表达变化，bus 不感知压缩。
pub struct ReminderBus {
    sources: Vec<ReminderSource>,
    seen: Mutex<HashSet<(ReminderKind, String)>>,
    /// 已注入过基线的 kind 集合：判定后续快照注入是否为「刷新」（首轮前置
    /// 权威层级声明，刷新前置替换语义声明，对齐 dsh 两态基线语义）。
    baselines_seen: Mutex<HashSet<ReminderKind>>,
    max_bytes: usize,
}

/// 单 run 提醒注入的总字节预算缺省值。
pub const DEFAULT_REMINDER_MAX_BYTES: usize = 8 * 1024;

impl ReminderBus {
    /// 以给定 source 集与预算构造总线。
    pub fn new(sources: Vec<ReminderSource>, max_bytes: usize) -> Self {
        Self {
            sources,
            seen: Mutex::new(HashSet::new()),
            baselines_seen: Mutex::new(HashSet::new()),
            max_bytes,
        }
    }

    /// 无 source 的空总线（source 渐进接入期的缺省装配）。
    pub fn empty() -> Self {
        Self::new(Vec::new(), DEFAULT_REMINDER_MAX_BYTES)
    }

    /// 轮询全部 source，去重 + 基线装饰 + 预算截断，产出 meta 用户消息。
    ///
    /// 产出按 [`ReminderKind`] 声明序（= 优先级）稳定排序；超预算的提醒整条
    /// 丢弃并告警（后续可接 Notice 可见告警）。基线型 kind（
    /// [`is_baseline_kind`]）按「该 kind 是否曾注入」装饰两态 intro——预算
    /// 丢弃的不计入已注入，下次仍按首轮。
    pub async fn drain(&self) -> Vec<AgentMessage> {
        let mut reminders: Vec<Reminder> = Vec::new();
        for source in &self.sources {
            reminders.extend(source().await);
        }
        reminders.sort_by_key(|r| r.kind);

        let mut seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut baselines_seen = self
            .baselines_seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut out = Vec::new();
        let mut budget = self.max_bytes;
        for reminder in reminders {
            if let Some(digest) = &reminder.digest {
                if !seen.insert((reminder.kind, digest.clone())) {
                    continue;
                }
            }
            let phase = is_baseline_kind(reminder.kind).then(|| {
                if baselines_seen.contains(&reminder.kind) {
                    ReminderPhase::Refresh
                } else {
                    ReminderPhase::Baseline
                }
            });
            let wrapped = match phase {
                Some(phase) => wrap_system_reminder(&render_baseline_body(
                    reminder.kind.as_str(),
                    &reminder.body,
                    phase,
                )),
                None => wrap_system_reminder(&reminder.body),
            };
            if wrapped.len() > budget {
                tracing::warn!(
                    kind = reminder.kind.as_str(),
                    bytes = wrapped.len(),
                    budget = self.max_bytes,
                    "reminder exceeds remaining budget, dropped"
                );
                continue;
            }
            if phase.is_some() {
                baselines_seen.insert(reminder.kind);
            }
            budget -= wrapped.len();
            out.push(AgentMessage::user_meta_text(wrapped));
        }
        out
    }
}

/// 基线型类别：内容为指引性基线（快照注入，装饰权威层级 / 替换语义 intro）；
/// 其余类别为状态 / 边沿通知，不装饰。
fn is_baseline_kind(kind: ReminderKind) -> bool {
    matches!(
        kind,
        ReminderKind::Instructions | ReminderKind::Memory | ReminderKind::Skills
    )
}

#[cfg(test)]
#[path = "reminder_tests.rs"]
mod tests;
