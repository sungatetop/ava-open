//! 提醒 source 装配：总线型（instructions / plan / swarm / context）与快照
//! slot 型（goal / todo / memory / skills）。
//!
//! 总线 source 形态为 [`ReminderSource`] 闭包（对齐 SteeringSource 端口）：
//! 装配时捕获会话上下文（模式状态、指令加载器），每次调用返回当前待注入提醒
//! 快照；去重/包裹/预算归总线（`ava-harness` `ReminderBus`）。
//!
//! 快照 slot source 形态为 [`SlotSnapshotSource`] 闭包：每次调用返回当前完整
//! 内容（`Some(text)` / `None` = 空），经 [`ava_harness::SlotProjector`] 投影
//! 为 surface 上**同 slot 唯一的可替换节点**——内容变化换节点、不变去重、清空
//! 产 CLEARED 标记、压缩折叠后自动重建（对齐 dsh `runtime-context.ts`），
//! 不走总线追加式注入。
//!
//! 总线三类语义：
//! - **增量对账型**（instructions）：进程内按文件拆分快照，poll 时 diff——改/
//!   删仅产出该文件的 replace/remove 通知，新增回退全量基线，无变化不产出
//!   （对齐 dsh agent-instructions `changedSectionText` 对账语义，见设计文档
//!   §3.5）；
//! - **边沿型**（plan / swarm / context）：内部 prev 单元检测状态迁移，仅迁移
//!   沿产出提醒，digest 带单调计数保证「激活→解除→再激活」不被 seen 去重。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ava_harness::{Reminder, ReminderKind, ReminderSource, SlotSnapshotSource};
use futures_util::future::BoxFuture;

use crate::assembly::MemoryInjectionLimits;
use crate::instructions::InstructionsLoader;
use crate::sessions::SessionModeState;
use ava_harness::compaction::MeasureFn;

/// swarm 模式提示词（原 `/swarm` directive 斜杠命令提示词迁移）：主智能体
/// 扮演 coordinator/leader 编排子智能体并行执行任务。迁移为状态型 reminder：
/// 激活时随框架注入（强化措辞声明模式已启用），解除时注入解除通知——对齐
/// claude-code 模式开关通知语义。
const SWARM_MODE_PROMPT: &str = r#"You are now a team coordinator (leader). Your job is to orchestrate multiple sub-agents to accomplish the user's task in parallel.

## How to work
- Break the user's goal into independent sub-tasks.
- Use the `SpawnAgent` tool with `subagentType: "worker"` / `general-purpose` (full toolset) for implementation tasks, or `subagentType: "explore"` for read-only research.
- Launch independent sub-agents in parallel (multiple tool calls in one message).
- Synthesize the workers' results and report a concise summary to the user.
- Do not delegate work you can handle directly with your own tools.
- Each worker prompt must be self-contained — workers cannot see your conversation."#;

/// plan 模式解除通知（激活提示词复用 `plan_mode_text`，解除为轻量告知）。
const PLAN_MODE_OFF_PROMPT: &str =
    "Plan mode is no longer active. You may now execute: edits and non-readonly tools are \
     available again (subject to normal approval rules).";

/// swarm 模式解除通知。
const SWARM_MODE_OFF_PROMPT: &str =
    "Swarm mode is no longer active. Resume working directly with your own tools; stop \
     spawning or coordinating sub-agents.";

/// 边沿型 source 共享的迁移检测单元：prev 状态 + 单调计数（digest 唯一化）。
struct EdgeState {
    prev: Mutex<Option<bool>>,
    seq: AtomicU64,
}

impl EdgeState {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            prev: Mutex::new(None),
            seq: AtomicU64::new(0),
        })
    }

    /// 状态迁移判定：与上次相同返回 `None`；迁移沿返回 `(当前状态, 唯一 digest)`。
    ///
    /// 首次 poll 例外：静止态（`false`）静默落基线不发提醒（新会话无「解除」
    /// 噪声）；激活态照常产出（重启/恢复后的 plan 重锚定）。
    fn transition(&self, current: bool) -> Option<(bool, String)> {
        let mut prev = self
            .prev
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *prev == Some(current) {
            return None;
        }
        if prev.is_none() && !current {
            *prev = Some(false);
            return None;
        }
        *prev = Some(current);
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        Some((
            current,
            format!("{}-{n}", if current { "on" } else { "off" }),
        ))
    }
}

/// instructions 增量对账单元：按文件路径拆分的上轮内容快照 + 单调计数（通知
/// digest 唯一化，形态对齐 [`EdgeState`]）。
struct InstructionsDiff {
    prev: Mutex<Option<HashMap<PathBuf, String>>>,
    seq: AtomicU64,
}

impl InstructionsDiff {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            prev: Mutex::new(None),
            seq: AtomicU64::new(0),
        })
    }

    fn next_digest(&self) -> String {
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        format!("chg-{n}")
    }
}

/// instructions source（增量对账型）：全局 + 项目 AGENTS.md 链，进程内按文件
/// 拆分快照，poll 时 diff——首轮全量基线注入；此后改/删仅产出该文件的
/// replace/remove 通知（对齐 dsh agent-instructions `changedSectionText`
/// 语义，长会话不再整链重灌），新增文件回退全量基线；无变化不产出（对账
/// 去重自总线前移至 source）。通知不关心改动来源（poll 读磁盘实时内容）。
pub(crate) fn instructions_source(
    data_dir: PathBuf,
    workspace: PathBuf,
    on_first_baseline: Option<Arc<dyn Fn() + Send + Sync>>,
) -> ReminderSource {
    let diff = InstructionsDiff::new();
    Arc::new(move || {
        let loader = InstructionsLoader::new(&data_dir, &workspace);
        let diff = Arc::clone(&diff);
        let on_first_baseline = on_first_baseline.clone();
        Box::pin(async move {
            let current: HashMap<PathBuf, String> = loader
                .files()
                .into_iter()
                .map(|f| (f.path, f.content))
                .collect();
            let mut prev = diff
                .prev
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut out = Vec::new();
            match prev.as_mut() {
                // 首轮：全量基线（空集时 load 返回 None，不产出）；确认
                // 注入后触发通知回调（落盘 + 广播与真实注入同 poll）。
                None => {
                    if let Some(reminder) = full_baseline(&loader, diff.next_digest()) {
                        if let Some(cb) = on_first_baseline {
                            cb();
                        }
                        out.push(reminder);
                    }
                }
                Some(old) => {
                    let removed: Vec<PathBuf> = old
                        .keys()
                        .filter(|path| !current.contains_key(*path))
                        .cloned()
                        .collect();
                    let added = current.keys().any(|path| !old.contains_key(path));
                    // 新增文件 → 全量基线回退（已覆盖同时发生的修改）；
                    // 否则逐文件 replace 通知。
                    if added {
                        out.extend(full_baseline(&loader, diff.next_digest()));
                    } else {
                        for (path, content) in &current {
                            if old.get(path) != Some(content) {
                                out.push(Reminder::state(
                                    ReminderKind::Instructions,
                                    Some(diff.next_digest()),
                                    replace_notice(&loader, path, content),
                                ));
                            }
                        }
                    }
                    for path in &removed {
                        out.push(Reminder::state(
                            ReminderKind::Instructions,
                            Some(diff.next_digest()),
                            remove_notice(&loader, path),
                        ));
                    }
                }
            }
            *prev = Some(current);
            out
        }) as BoxFuture<'static, Vec<Reminder>>
    })
}

/// 全量基线提醒（首轮 / 新增文件回退）：`loader.load()` 合并渲染文本。
fn full_baseline(loader: &InstructionsLoader, digest: String) -> Option<Reminder> {
    let text = loader.load()?;
    Some(Reminder::state(
        ReminderKind::Instructions,
        Some(digest),
        text,
    ))
}

/// replace 通知（对齐 dsh `changedSectionText` replace 文案）：仅含变更文件新内容。
fn replace_notice(loader: &InstructionsLoader, path: &Path, content: &str) -> String {
    let display = loader.tag_for(path);
    format!(
        "Updated instructions from: {display}\n\nThis file changed after it was loaded. Use the \
         following content instead of the previously loaded instructions from this file.\n\n\
         {content}"
    )
}

/// remove 通知（对齐 dsh `changedSectionText` remove 文案）。
fn remove_notice(loader: &InstructionsLoader, path: &Path) -> String {
    let display = loader.tag_for(path);
    format!(
        "Instructions removed: {display}\n\nThe previously loaded instructions from this file \
         no longer apply."
    )
}

/// memory slot source（快照型）：`MEMORY.md` 索引行注入（自 system prompt
/// 静态分节迁移；零轮次被动召回，详细内容按需 `ReadMemory`）。支持多 store
/// 合并（系统级全局库在前优先、项目级库随后），条目数与渲染字节双预算，
/// 超限按行截断——行序即重要度序（全局行优先占预算、整合 agent 维护）；
/// 全空返回 `None`（slot 投影静默，先前有快照时为 CLEARED）。
pub(crate) fn memory_source(
    stores: Vec<ava_harness::memory::MemoryStore>,
    limits: MemoryInjectionLimits,
) -> SlotSnapshotSource {
    Arc::new(move || {
        let stores = stores.clone();
        Box::pin(async move {
            // 全局行优先收集（store 序即优先级序），随后统一按预算截断。
            let mut entries: Vec<String> = Vec::new();
            for store in &stores {
                if let Ok(content) = store.entrypoint() {
                    entries.extend(
                        content
                            .lines()
                            .map(str::trim)
                            .filter(|line| is_memory_index_line(line))
                            .map(str::to_string),
                    );
                }
            }
            if entries.is_empty() {
                return None;
            }
            let mut body = String::from(
                "## Memory\n\n以下是用户的长期记忆索引（项目级与系统级全局库合并，系统级条目\
                 跨工作区共享）。详细内容用 ReadMemory 工具读取；保存跨工作区共享的用户级\
                 事实时，用 SaveMemory 并传 scope=\"system\"（类型须为 user）：\n",
            );
            let mut rendered = 0usize;
            for entry in entries.into_iter().take(limits.max_entries) {
                // 字节预算按行截断：下一条放不下即止。
                if body.len() + entry.len() + 1 > limits.max_bytes {
                    break;
                }
                body.push_str(&entry);
                body.push('\n');
                rendered += 1;
            }
            (rendered > 0).then_some(body)
        }) as BoxFuture<'static, Option<String>>
    })
}

/// `MEMORY.md` 索引行判定：`- [Title](file.md) — hook`（对齐 ava-memory
/// `format_index_line`；标题等非索引行不注入）。
fn is_memory_index_line(line: &str) -> bool {
    line.starts_with("- [") && line.contains("](")
}

/// skills 目录 slot source（快照型）：技能目录实时回调（自 system prompt 静态
/// 分节迁移，渐进式披露），目录文本非空时注入（对齐 dsh tool-skill；空目录
/// 返回 `None` 不产生噪声）。
pub(crate) fn skills_source(
    catalog: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
) -> SlotSnapshotSource {
    Arc::new(move || {
        let text = catalog.as_ref().and_then(|catalog| catalog());
        Box::pin(async move { text.filter(|text| !text.is_empty()) })
            as BoxFuture<'static, Option<String>>
    })
}

/// goal 上下文 slot source（快照型）：存在 goal 时产出 `<active-goal>` 块
/// （status/elapsed/tokens/turns 每 turn 刷新，内容变化即换节点），无 goal
/// 返回 `None`（先前有快照时为 CLEARED）。
pub(crate) fn goal_source(
    partition: ava_harness::transcript::UserPartition,
    workspace: PathBuf,
    session_id: String,
) -> SlotSnapshotSource {
    Arc::new(move || {
        let store = ava_harness::transcript::goal::GoalStore::new_in(
            &partition,
            &workspace,
            Some(&session_id),
        );
        Box::pin(async move { crate::goal_tool::goal_context_section(&store) })
            as BoxFuture<'static, Option<String>>
    })
}

/// plan 模式 source（边沿型）：激活沿注入规划指令（`plan_mode_text` 全文），
/// 解除沿注入解除通知；静止期不产出。
pub(crate) fn plan_source(state: Arc<SessionModeState>) -> ReminderSource {
    let edge = EdgeState::new();
    Arc::new(move || {
        let state = Arc::clone(&state);
        let edge = Arc::clone(&edge);
        Box::pin(async move {
            let Some((active, digest)) = edge.transition(state.is_plan()) else {
                return Vec::new();
            };
            if active {
                match crate::sessions::plan_mode_text(&state) {
                    Some(text) => vec![Reminder::state(ReminderKind::Plan, Some(digest), text)],
                    None => Vec::new(),
                }
            } else {
                vec![Reminder::state(
                    ReminderKind::Plan,
                    Some(digest),
                    PLAN_MODE_OFF_PROMPT,
                )]
            }
        }) as BoxFuture<'static, Vec<Reminder>>
    })
}

/// swarm 模式 source（边沿型）：`enabled` 单元由 `/swarm` 指令 toggle，激活沿
/// 注入编排指令、解除沿注入解除通知。
pub(crate) fn swarm_source(enabled: Arc<Mutex<bool>>) -> ReminderSource {
    let edge = EdgeState::new();
    Arc::new(move || {
        let enabled = Arc::clone(&enabled);
        let edge = Arc::clone(&edge);
        Box::pin(async move {
            let current = *enabled
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some((active, digest)) = edge.transition(current) else {
                return Vec::new();
            };
            let body = if active {
                format!(
                    "Swarm mode is now enabled. Follow these instructions.\n\n{SWARM_MODE_PROMPT}"
                )
            } else {
                SWARM_MODE_OFF_PROMPT.to_string()
            };
            vec![Reminder::state(ReminderKind::Mode, Some(digest), body)]
        }) as BoxFuture<'static, Vec<Reminder>>
    })
}

/// todo 快照 slot source（快照型）：todo 落盘文件非空时产出任务清单行（含状态
/// 标记）——模型写 Todo 后下一 turn 即见刷新；缺失/解析失败/空清单返回
/// `None`（先前有快照时为 CLEARED）。
pub(crate) fn todo_source(store_path: Option<PathBuf>) -> SlotSnapshotSource {
    Arc::new(move || {
        let store_path = store_path.clone();
        Box::pin(async move {
            let path = store_path?;
            let raw = std::fs::read_to_string(&path).ok()?;
            let items = serde_json::from_str::<Vec<ava_toolkit::todo::TodoItem>>(&raw).ok()?;
            if items.is_empty() {
                return None;
            }
            let mut body =
                String::from("Current todo list (update it via TodoWrite as work progresses):\n");
            for item in &items {
                let mark = if item.is_completed() { "x" } else { " " };
                let display = if !item.is_completed() && !item.active_form.is_empty() {
                    &item.active_form
                } else {
                    &item.content
                };
                body.push_str(&format!("- [{mark}] {display}\n"));
            }
            Some(body)
        }) as BoxFuture<'static, Option<String>>
    })
}

/// 上下文占用阈值档位（常量，无配置项）：占用百分比达到档位即产出提醒，
/// 只报「当前已达的最高档」。文案指引外化状态与评估换窗（设计 §5.1）。
const CONTEXT_NOTICE_LEVELS: [(u32, &str); 2] = [
    (
        70,
        "Wrap up loose ends and persist important state to files now: use \
         GetContextRemaining to check the remaining budget, and remember that \
         anything not written to disk may be lost when the conversation is \
         auto-compacted.",
    ),
    (
        85,
        "Strongly consider calling NewContext with a handoff note to continue in a \
         fresh context window; otherwise the conversation will be auto-compacted \
         soon. Before switching, persist important state to files — the handoff \
         note should carry only what cannot be recovered from disk.",
    ),
];

/// 上下文占用 source（边沿型）：占用跨越阈值档位时注入提醒（补齐旧
/// ava-engine 低水位提醒的迁移缺口）。digest = `"{边界代数}:{档位}"`——同档
/// 不重复注入；压缩/切换提交推进边界代数后，同档自动重武装（等价旧 latch
/// 清空语义）。无实测基线或基线为 0 → 空产出（诚实渲染，对齐
/// `GetContextRemaining`）。
pub(crate) fn context_source(
    measure: MeasureFn,
    boundary_generation: Arc<dyn Fn() -> u32 + Send + Sync>,
) -> ReminderSource {
    Arc::new(move || {
        // F 单一出口：占用经 measure 端口实时测量（meter 投影），无实测基线
        // → 空产出（诚实渲染，对齐 `GetContextRemaining`）。
        let usage = (measure)()
            .filter(|u| u.used_tokens > 0)
            .map(|u| u.used_percent);
        let generation = boundary_generation();
        Box::pin(async move {
            let Some(percent) = usage else {
                return Vec::new();
            };
            let Some((level, guidance)) = CONTEXT_NOTICE_LEVELS
                .iter()
                .rev()
                .find(|(threshold, _)| percent >= *threshold)
            else {
                return Vec::new();
            };
            let body = format!(
                "Context window usage has reached {percent}% ({level}% threshold). \
                 {guidance}"
            );
            vec![Reminder::state(
                ReminderKind::Context,
                Some(format!("{generation}:{level}")),
                body,
            )]
        }) as BoxFuture<'static, Vec<Reminder>>
    })
}

/// 上下文占用提醒装配对：占用测量端口（F 单一出口，与 `InteractiveDeps.measure`
/// 同源）+ 边界代数回调（压缩/切换提交后递增，重武装依据）。
pub(crate) type ContextUsageGate = (MeasureFn, Arc<dyn Fn() -> u32 + Send + Sync>);

/// 会话级提醒总线装配输入：总线 source 捕获的会话上下文（增量对账 + 边沿型）。
pub(crate) struct ReminderBusInputs {
    /// 会话数据根（instructions 全局文件）。
    pub data_dir: PathBuf,
    /// 会话工作区根（instructions 项目链）。
    pub workspace: PathBuf,
    /// 权限模式状态（plan 边沿检测）。
    pub mode_state: Arc<SessionModeState>,
    /// swarm 开关（`/swarm` toggle 的边沿检测单元）。
    pub swarm_enabled: Arc<Mutex<bool>>,
    /// 上下文占用提醒（`None` = 未装配）。
    pub context: Option<ContextUsageGate>,
    /// 首轮基线注入回调（`None` = 无 notice 下发）：instructions 首轮
    /// `full_baseline` 确认产出时同步触发（对齐 dsh「折入批次」时点——通知
    /// 落盘与真实注入同 poll）。
    pub on_first_baseline: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// 汇集总线型 source（instructions / plan / swarm / context）为会话级总线
/// （缺省预算）。快照型状态（goal / todo / skills / memory）不在此列——经
/// [`runtime_context_slots`] 走 slot 投影（同 slot 唯一可替换节点）。
pub(crate) fn reminder_bus(inputs: ReminderBusInputs) -> ava_harness::ReminderBus {
    let ReminderBusInputs {
        data_dir,
        workspace,
        mode_state,
        swarm_enabled,
        context,
        on_first_baseline,
    } = inputs;
    let mut sources = vec![
        instructions_source(data_dir, workspace, on_first_baseline),
        plan_source(mode_state),
        swarm_source(swarm_enabled),
    ];
    if let Some((measure, generation)) = context {
        sources.push(context_source(measure, generation));
    }
    ava_harness::ReminderBus::new(sources, ava_harness::DEFAULT_REMINDER_MAX_BYTES)
}

/// 会话级快照 slot 装配输入（goal / todo / skills / memory 的捕获上下文）。
pub(crate) struct RuntimeContextInputs {
    /// 用户分区（goal store 落点；目录即边界）。
    pub partition: ava_harness::transcript::UserPartition,
    /// 会话工作区根（goal store / memory store 解析）。
    pub workspace: PathBuf,
    /// 会话 id（goal store 隔离键）。
    pub session_id: String,
    /// todo 落盘路径（与 TodoWrite 工具派生一致；`None` = 无 todo slot）。
    pub todo_store_path: Option<PathBuf>,
    /// 技能目录回调（`None` = 未装配；文本非空且变化时刷新）。
    pub skill_catalog: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    /// 记忆索引注入（`None` = 关闭；store 列表 + 限额，序即优先级——系统级
    /// 全局库在前、项目级库随后，对齐原 `MemoryInjection` 装配）。
    pub memory: Option<(Vec<ava_harness::memory::MemoryStore>, MemoryInjectionLimits)>,
}

/// 汇集快照型状态 source（goal / todo / skills / memory）为 slot 投影器：
/// 经 [`ava_harness::SlotProjector`] 注入为 surface 上同 slot 唯一的可替换
/// 节点（对齐 dsh `runtime-context.ts`）；压缩折叠自动重建由压缩策略的
/// `note_folded` 驱动。runner 在 preStep 边界 drain（紧随总线 drain 之后）。
pub(crate) fn runtime_context_slots(
    inputs: RuntimeContextInputs,
) -> Arc<ava_harness::SlotProjector> {
    let RuntimeContextInputs {
        partition,
        workspace,
        session_id,
        todo_store_path,
        skill_catalog,
        memory,
    } = inputs;
    let mut sources: Vec<(ReminderKind, SlotSnapshotSource)> = vec![
        (
            ReminderKind::Goal,
            goal_source(partition, workspace, session_id),
        ),
        (ReminderKind::Todo, todo_source(todo_store_path)),
        (ReminderKind::Skills, skills_source(skill_catalog)),
    ];
    if let Some((store, limits)) = memory {
        sources.push((ReminderKind::Memory, memory_source(store, limits)));
    }
    Arc::new(ava_harness::SlotProjector::new(sources))
}

#[cfg(test)]
#[path = "reminders_tests.rs"]
mod tests;
