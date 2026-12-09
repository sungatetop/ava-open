//! CompactionStrategy — `transform_context` 视图压缩策略。
//!
//! 边界状态模型：策略持有 `boundary { summary, index }`，请求视图 =
//! `[摘要 user] + messages[index..]`，持久上下文全史不动（设计 §1 裁定）。
//! 两段式管线（对齐 dsh `compactIfNeeded`，设计 `compaction-retention-window-refactor.md`
//! §4.1）：确定性段 prune/offload（E1，无模型调用，入窗即放行）→ 折叠段
//! 「复位到保留窗」重试循环（`select_fold_range` 选区 → 摘要 → E2 前进判据 →
//! 提交 → 重估，循环 ≤ compaction_retries + 1；溢出闩 retain=0 强制全折）。
//! 视图头部 pinned user 合成保住活跃请求原文（D3）；manual 全折不套判据；
//! 含熔断/事件语义。压缩成功必触发 persist 落盘回调（§4.5，同持锁区间先更
//! 状态后调回调）。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ava_providers::{ContentBlock, InputContentBlock, ToolDefinition, Usage};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::hooks::TransformContext;
use crate::message::AgentMessage;
use crate::meter::{MeterState, SurfaceEvent, UsageSample};
use crate::runtime_context::SlotProjector;
use crate::tools::{parse_slot_reminder, wrap_system_reminder};

use super::window::{
    RequestContextRecord, WindowRegistration, WindowResolution, WindowResolver,
};

use super::fold_selection::{pinned_user_text, retain_window_tokens, select_fold_range};
use super::prune::{PrunedEntry, offload_images_until_fit, prune_tool_results, replay_prune};
use super::prompt::{get_compact_user_summary_message, handoff_message};
use super::reinject::{collect_reinject, reinject_message_text, ReinjectAttachment};
use super::tokens::{
    approx_message_tokens, approx_messages_tokens, auto_compact_threshold_for_window,
    context_display_window, context_used_percent, estimate_context_tokens, effective_input_window,
    effective_input_window_with, get_context_window, MANUAL_COMPACT_BUFFER_TOKENS,
};
use super::{CompactionRequestContext, Compactor, Handoff, PersistFn, PersistedCompaction, PersistedContextSwitch};

/// 上下文占用快照（复用 transcript 落盘同构类型；镜像前端 `ContextUsage` 契约）。
pub use crate::transcript::TranscriptContextUsage as ContextUsage;

/// 上下文占用测量（F 阶段单一出口，plan §F）：meter 投影 + 窗口分母的最终
/// 形态，percent 公式唯一维护点。所有消费点（run sink 快照 / 交互
/// GetContextRemaining / 提醒总线 context source / sessions pill）一律经
/// [`CompactionStrategy::measure`] 取数，禁止旁路计算。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenMeasurement {
    pub used_tokens: u32,
    pub max_tokens: u32,
    pub used_percent: u32,
}

impl From<TokenMeasurement> for ContextUsage {
    fn from(m: TokenMeasurement) -> Self {
        ContextUsage {
            used_tokens: m.used_tokens,
            max_tokens: m.max_tokens,
            used_percent: m.used_percent,
        }
    }
}

/// meter 事件溯源持久化形态（F 阶段，观测 = 会话日志的纯投影）：Sample 锚点
/// 与 [`SurfaceEvent`] 三态的 serde 组合，按序重放（[`CompactionStrategy::replay_meter`])
/// 复原账本（锚点 + 账面 + 在账价表）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MeterEvent {
    /// usage 采样（实测锚点）。
    Sample { pressure_tokens: u32 },
    /// 消息入面。
    Append { seq: u64, price: u32 },
    /// 压缩替换。
    Replace { from_seq: u64, to_seq: u64, summary_price: u32 },
    /// 图片卸载差价。
    OffloadDelta { delta: i64 },
    /// 工具结果裁剪重定价（D5 seq-keyed）：`seq` 首次被裁剪时账面价重估为
    /// `price`；重放恢复 `pruned_seqs` 集合（视图重建会重复裁剪，账本不重复
    /// 入账的幂等键）。
    Pruned { seq: u64, price: u32 },
}

impl MeterEvent {
    /// 折入账本（重放与实时入账共用同一 fold 语义）。
    pub(crate) fn fold(&self, meter: &mut MeterState) {
        match self {
            Self::Sample { pressure_tokens } => {
                meter.sample(UsageSample { pressure_tokens: *pressure_tokens });
            }
            Self::Append { seq, price } => {
                meter.fold(&SurfaceEvent::Append { seq: *seq, price: *price });
            }
            Self::Replace { from_seq, to_seq, summary_price } => {
                meter.fold(&SurfaceEvent::Replace {
                    from_seq: *from_seq,
                    to_seq: *to_seq,
                    summary_price: *summary_price,
                });
            }
            Self::OffloadDelta { delta } => {
                meter.fold(&SurfaceEvent::OffloadDelta { delta: *delta });
            }
            Self::Pruned { seq, price } => {
                meter.fold(&SurfaceEvent::Prune { seq: *seq, price: *price });
            }
        }
    }
}

impl From<&SurfaceEvent> for MeterEvent {
    fn from(event: &SurfaceEvent) -> Self {
        match event {
            SurfaceEvent::Append { seq, price } => Self::Append { seq: *seq, price: *price },
            SurfaceEvent::Replace { from_seq, to_seq, summary_price } => {
                Self::Replace { from_seq: *from_seq, to_seq: *to_seq, summary_price: *summary_price }
            }
            SurfaceEvent::OffloadDelta { delta } => Self::OffloadDelta { delta: *delta },
            SurfaceEvent::Prune { seq, price } => Self::Pruned { seq: *seq, price: *price },
        }
    }
}

/// surface 事件落盘端口（F 阶段）：每次账面变更批持久化（transcript notice，
/// `subtype="surface_event"`，log-only）。调用点必须在 meter 锁外（锁纪律：
/// meter 锁不与 transcript 锁嵌套）。
pub type SurfacePersistFn = Arc<dyn Fn(&[MeterEvent]) + Send + Sync>;

/// 上下文占用测量端口（F 单一出口的消费形态）：闭包化隔离 assembly / 提醒
/// 总线层对策略类型的直接依赖（测试注入便利）。
pub type MeasureFn = Arc<dyn Fn() -> Option<ContextUsage> + Send + Sync>;

/// 压缩事件（payload 镜像 ava-app/src/types/engine.ts 契约与设计 §6.5 压缩子
/// 生命周期 4 项 2/3 态词表，M10 直映射会话 WS）。`Start…End` 为 bracket 对：
/// 无论 outcome 配对发射（session 侧配对落盘，fork/seed 靠未闭合 bracket 识别
/// 历史切分）。
#[derive(Debug, Clone)]
pub enum CompactionEvent {
    /// 压缩开始（bracket 开；source = "auto" | "manual"）。
    Start { source: Arc<str> },
    /// 摘要落定（update 态，位于 Start…End 之间）：`text` 为摘要全文（UI 分隔线
    /// 内容），`uuid` 与 persist notice 落盘同源（live 分隔线 / 重读投影对键）。
    /// 零缩减终态与失败/取消无本事件。
    Summary {
        text: Arc<str>,
        messages_summarized: usize,
        pre_tokens: u32,
        post_tokens: u32,
        uuid: String,
    },
    /// 压缩终态（bracket 闭，2/3 态）：失败/取消是 `outcome` 取值（原因独立成
    /// 事件违规，对齐 §6.5）；`reason` 仅 failed 携带；失败/取消时 pre/post/
    /// 计数为零值占位。
    End {
        outcome: CompactionOutcome,
        reason: Option<Arc<str>>,
        pre_compact_tokens: u32,
        post_compact_tokens: u32,
        messages_summarized: usize,
        context: Option<ContextUsage>,
    },
    /// 工具结果裁剪（D6，确定性段首次产出）：`count` = 本次新裁剪条数，
    /// `tokens_saved` = 账面差价合计。轻量事件——无 Start/End 义务（无 started
    /// 的独立瞬时裁剪单发）。
    Prune { count: usize, tokens_saved: u32 },
}

/// 压缩终态（[`CompactionEvent::End`] outcome；`as_str` 对齐 wire 词表）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionOutcome {
    /// 摘要提交成功（含零缩减终态）。
    Completed,
    /// 摘要失败（计熔断）。
    Failed,
    /// 竞速取消（不计失败）。
    Cancelled,
}

impl CompactionOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// 事件注入端口（M7 ApprovalEmitter 同款；M10 映射 1:1 到会话 WS）。
pub type CompactionEmitter = Arc<dyn Fn(&CompactionEvent) + Send + Sync>;

/// 窗口派生覆盖对（纯函数传参收拢）：reactive 自愈的输入真值窗口 + 实际请求
/// 输出预留（dsh 对齐），均 `None` 走模型查表旧口径。
#[derive(Debug, Clone, Copy, Default)]
struct WindowOverrides {
    window: Option<u32>,
    reserve: Option<u32>,
}

/// 压缩策略配置。
#[derive(Debug, Clone)]
pub struct CompactionConfig {
    /// 自动压缩总开关。
    pub enabled: bool,
    /// 显式阈值（`min(派生)` 只下调）。
    pub threshold_override: Option<u32>,
    /// 熔断阈值：连续失败 ≥ N 跳过管线；0 = 禁用自动压缩。
    pub max_consecutive_failures: u32,
    /// 窗口覆盖（reactive 自愈写入的输入侧真值，直通不打折）。
    pub window_override: Option<u32>,
    /// 实际请求输出预留（对齐 dsh compaction-basic：token 预算一律排除**实际
    /// 请求**的输出预留）。`start_run` 在 `config.max_tokens` 定型后写入；None
    /// 回退 min(模型输出上限, 20K) 旧口径。
    pub output_reserve_override: Option<u32>,
    /// 模型名（阈值派生 / 占比换算分母）。
    pub model: String,
    /// 表面账本门控开关：true（默认，dsh meter.measure 实测锚定语义）时门控
    /// 读 meter 投影（实测锚点 + 账面增量 + reconcile 对账，见 [`crate::meter`]），
    /// 旧口径仅作 ±15% 对账告警参考；false（shadow 模式）时门控逐字节维持旧
    /// 口径，账本仅照常入账不消费。
    pub meter_gate: bool,
    /// 保留窗比例（dsh `retainRatio`）：折叠后保留窗预算 = floor(输入窗口 ×
    /// 本值)，默认 0.16——超阈即复位到输入预算的 ~16%，对齐 dsh 形态。
    pub retain_ratio: f64,
    /// 折叠重试轮数（dsh `compactionRetries`）：提交后重估仍超阈时再选区重折
    /// 的额外轮数（单次 transform 内总尝试 ≤ 本值 + 1），默认 1。
    pub compaction_retries: u32,
    /// 折叠资格下限（token）：被折区间账面价低于此值不做摘要——为一条小尾巴
    /// 做一次真实模型调用得不偿失（零缩减空转防护），默认 10K。
    pub min_fold_tokens: u32,
}

impl Default for CompactionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold_override: None,
            max_consecutive_failures: 3,
            window_override: None,
            output_reserve_override: None,
            model: String::new(),
            meter_gate: true,
            retain_ratio: 0.16,
            compaction_retries: 1,
            min_fold_tokens: 10_000,
        }
    }
}

/// 边界呈现种类（设计 §5.2 D7）：Compacted = LLM 摘要压缩（系统提交，
/// build_view 走 `get_compact_user_summary_message` 包裹模板）；Handoff =
/// 模型手写交接笔记的整窗切换（模型提交，summary 即 `handoff_message`
/// 渲染产物，build_view 原样入列）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoundaryKind {
    Compacted,
    Handoff,
}

/// 压缩边界：摘要文本 + 被折叠的消息前缀长度（全史坐标）+ 边界前最后一条
/// 消息的文本指纹（身份校验；全史坐标在活跃链组成变化 rewind/血缘分叉时
/// 失效，指纹用于守卫重定位，对齐 dsh 按消息身份而非位置定位边界的语义）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Boundary {
    pub summary: String,
    pub index: usize,
    /// 呈现种类（serde default = Compacted：持久形态缺字段按压缩边界读回）。
    #[serde(default)]
    pub kind: BoundaryKind,
    /// 边界前最后一条消息的指纹（`message_boundary_tail`；serde default 兼容
    /// 旧持久形态——空指纹跳过校验，维持旧「index ≤ len 即有效」语义）。
    #[serde(default)]
    pub tail: String,
}

/// 策略状态（Serialize：M10 随会话持久；恢复入口 [`CompactionState::from_persisted`]）。
#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct CompactionState {
    pub(crate) boundary: Option<Boundary>,
    pub(crate) consecutive_failures: u32,
    pub(crate) compaction_count: u32,
    /// 整窗切换累计次数（运行时口径，不持久化——观测以 notice payload 为准；
    /// 与 compaction_count 求和构成 [`CompactionStrategy::boundary_generation`]）。
    pub(crate) context_switch_count: u32,
    /// 压缩后重注入附件（build_view 以 system-reminder 框架合成于摘要后；随
    /// payload 恢复）。
    pub(crate) reinject: Option<ReinjectAttachment>,
}

impl CompactionState {
    /// 从落盘 payload 重建边界（M10 会话恢复时调用；payload 经 transcript notice
    /// 读侧按 `kind=="compacted"` 过滤 + JSON 反序列化解析）。
    ///
    /// 校验通过 → 带边界的初始状态；序数越界或指纹不符 → `None`（保守回退全史：
    /// 宁可多耗 token 不可丢上下文）。
    pub fn from_persisted(payload: &PersistedCompaction, messages: &[AgentMessage]) -> Option<Self> {
        if payload.boundary == 0 || payload.boundary > messages.len() {
            return None;
        }
        let tail = messages
            .get(payload.boundary - 1)
            .map(message_boundary_tail)
            .unwrap_or_default();
        // 指纹不符（落盘后活跃链组成变化）：按指纹重定位边界 index；定位失败
        // 保守回退全史（宁多耗 token 不丢上下文）。
        let index = if tail == payload.boundary_tail {
            payload.boundary
        } else {
            relocate_boundary_index(&payload.boundary_tail, messages)?
        };
        Some(Self {
            boundary: Some(Boundary {
                summary: payload.summary.clone(),
                index,
                kind: BoundaryKind::Compacted,
                tail: payload.boundary_tail.clone(),
            }),
            consecutive_failures: 0,
            compaction_count: payload.compaction_count,
            context_switch_count: 0,
            reinject: payload.reinject.clone(),
        })
    }

    /// 从整窗切换落盘 payload 重建边界（设计 §5.4；payload 经 transcript notice
    /// 读侧按 `kind=="new_context"` 过滤 + JSON 反序列化解析）。
    ///
    /// 指纹校验同 [`Self::from_persisted`]；summary = `handoff_message` 渲染
    /// 产物（kind = Handoff），reinject 恒 `None`（工作集文件由模型按下窗笔记
    /// 自行重开，不做 cc post-compact restoration）。校验失败 → `None`（保守
    /// 回退全史）。
    pub fn from_handoff(payload: &PersistedContextSwitch, messages: &[AgentMessage]) -> Option<Self> {
        if payload.boundary == 0 || payload.boundary > messages.len() {
            return None;
        }
        let tail = messages
            .get(payload.boundary - 1)
            .map(message_boundary_tail)
            .unwrap_or_default();
        // 指纹重定位同 [`Self::from_persisted`]。
        let index = if tail == payload.boundary_tail {
            payload.boundary
        } else {
            relocate_boundary_index(&payload.boundary_tail, messages)?
        };
        Some(Self {
            boundary: Some(Boundary {
                summary: handoff_message(&payload.note, &payload.files),
                index,
                kind: BoundaryKind::Handoff,
                tail: payload.boundary_tail.clone(),
            }),
            consecutive_failures: 0,
            compaction_count: 0,
            context_switch_count: 1,
            reinject: None,
        })
    }

    /// 当前边界（只读；M8 集成测试断言 / M10 恢复观测用）。
    pub fn boundary(&self) -> Option<&Boundary> {
        self.boundary.as_ref()
    }
}

/// 视图压缩策略：组装 harness `transform_context` 钩子（M8 测试驱动；M10 按会话构造挂钩）。
pub struct CompactionStrategy {
    config: Mutex<CompactionConfig>,
    state: Mutex<CompactionState>,
    summarizer: Arc<dyn Compactor>,
    cancel: CancellationToken,
    emit: CompactionEmitter,
    persist: PersistFn,
    overhead_tokens: AtomicU32,
    /// surface 事件落盘端口（F 阶段装配接线；`None` = 未接线，账本仅内存存活）。
    /// 调用点在 meter 锁外（persist 闭包内锁 transcript）。
    surface_persist: Mutex<Option<SurfacePersistFn>>,
    /// 原请求上下文快照（KV cache 前缀复用）：`start_run` 装配后随 overhead
    /// 一并刷新（system prompt + 收敛后工具面）；convert 与路由请求同源且恒定，
    /// 构造即以 `basic_convert_to_llm` 初始化（Arc 持有，summarize 时快照克隆）。
    request_ctx: Mutex<Arc<CompactionRequestContext>>,
    /// 工作区根（重注入收集的相对路径解析基准；装配方注入）。
    ws_root: PathBuf,
    /// 上次 transform 时的全史长度（运行时时间刻度，不持久化）：锚点搜索下界的
    /// 换算基准——只认上次门控之后新增消息里的响应为 usage 锚点，压缩边界
    /// commit 前保留段的旧口径 usage（含被摘要历史）不作为锚点。
    last_seen_len: AtomicUsize,
    /// 溢出闩（运行时一次性信号，不持久化）：prompt_too_long 自愈置位，下次
    /// transform 门控消费——跳过「未超限放行」无条件走压缩管线。估算口径在
    /// 图片/base64 场景可能仍低估（网关按文本计费），闩保证自愈后压缩必然
    /// 发生（对齐 dsh `maxOverflowRetries` 的下一请求自愈语义）。
    overflow_latch: AtomicBool,
    /// 窗口契约解析（阶段 B，S2「窗口有主」）：装配期种子 + 模型键控——模型
    /// 匹配时 UI 分母 / 门控 / 占比一律读它，模型切换（不匹配）回退旧链并就地
    /// 重解析。`window_override`（reactive 自愈输入侧真值）仍最高优先。
    window_resolution: Mutex<Option<(String, WindowResolution)>>,
    /// 窗口解析端口（阶段 B 下沉）：静态表/默认兜底在 harness 内建；宿主显式
    /// 配置来源经此端口注入（user.db 留在宿主）。
    window_resolver: Arc<dyn WindowResolver>,
    /// 最近一次 request_context 登记记录（prepare_request 挂点去重键：provider/
    /// model/窗口/来源任一变化才重复落盘）。
    last_registered: Mutex<Option<RequestContextRecord>>,
    /// 表面账本（阶段 A1b，S1「一个账本、一个投影、一个数」）：消息面变更经
    /// [`SurfaceEvent`] 折入，门控消费与否由 `config.meter_gate` 决定；入账
    /// 恒开（运维成本 = 每消息一次 Mutex + 定点算术），保证 flag 开启瞬间
    /// 账本与全史同相。锁纪律：meter 锁**不与其他任何锁嵌套**（各接线点均
    /// 先取所需状态、释放后再短临界区折账）。
    meter: Mutex<MeterState>,
    /// 已入账的全史前缀长度（Append 补记游标；与压缩边界 index 同坐标系）。
    /// transform 每次以全史长度权威重锚，单步内 record_assistant 的序错位
    /// 不跨请求累积。
    surface_len: AtomicUsize,
    /// 已入账裁剪的 seq 集（D5 幂等键）：同一 seq 的裁剪账面仅首次入账。
    /// 重放恢复，不进 CompactionState payload（surface 事件日志已是持久源，
    /// 避免双源）。
    pruned_seqs: Mutex<HashSet<u64>>,
    /// 裁剪覆盖表（dsh durable prune 对齐，seq → 裁剪后消息）：prune/offload
    /// 的视图变换**持久化**于此，`build_view` 重建视图时应用——请求视图恒为
    /// 已裁形态，轮际不回弹。
    ///
    /// 背景（事故复盘 2026-10-15）：裁剪只在「投影超阈值」轮执行，放行轮从
    /// 全史重建原文 → 载荷形态轮际交替（实测 84,625 ↔ 124,929）。锚点采样
    /// （裁剪轮请求实测）+ 账面增量算不出全史回弹的 38K 差价 → 门控系统性
    /// 低估 → 压缩永不触发 → prompt_too_long。持久化后「锚点请求视图 = 下轮
    /// 请求视图」，投影公式恢复成立。
    ///
    /// 全史原文保留（transcript/UI 可见），覆盖只作用于请求视图；重启后经
    /// `ensure_pruned_overrides` 从 `pruned_seqs`（Pruned 事件重放）+ 全史
    /// 原文确定性重算（prune 幂等：同原文同结果）。
    pruned_overrides: Mutex<BTreeMap<usize, AgentMessage>>,
    /// runtime-context 快照投影（阶段 H2）：压缩/交接边界提交时通知被折叠的
    /// retained slot，下个 preStep drain 自动重建（S3 机制化）。`None` =
    /// 未装配（子代理等无快照 source 的策略）。
    runtime_context: Option<Arc<SlotProjector>>,
}

impl CompactionStrategy {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: CompactionConfig,
        summarizer: Arc<dyn Compactor>,
        cancel: CancellationToken,
        emit: CompactionEmitter,
        persist: PersistFn,
        overhead_tokens: u32,
        ws_root: PathBuf,
        runtime_context: Option<Arc<SlotProjector>>,
        window_resolver: Arc<dyn WindowResolver>,
    ) -> Self {
        Self {
            config: Mutex::new(config),
            state: Mutex::new(CompactionState::default()),
            summarizer,
            cancel,
            emit,
            persist,
            overhead_tokens: AtomicU32::new(overhead_tokens),
            surface_persist: Mutex::new(None),
            request_ctx: Mutex::new(Arc::new(CompactionRequestContext {
                system: None,
                tools: Vec::new(),
                convert: crate::agent_runtime::basic_convert_to_llm(),
            })),
            ws_root,
            last_seen_len: AtomicUsize::new(0),
            overflow_latch: AtomicBool::new(false),
            window_resolution: Mutex::new(None),
            window_resolver,
            last_registered: Mutex::new(None),
            meter: Mutex::new(MeterState::default()),
            surface_len: AtomicUsize::new(0),
            pruned_seqs: Mutex::new(HashSet::new()),
            pruned_overrides: Mutex::new(BTreeMap::new()),
            runtime_context,
        }
    }

    /// 组装 harness `LoopHooks.transform_context` 闭包（M7 hook() 同款 Arc 捕获）。
    pub fn hook(self: &Arc<Self>) -> TransformContext {
        let strategy = Arc::clone(self);
        Arc::new(move |messages| {
            let strategy = Arc::clone(&strategy);
            Box::pin(async move { strategy.transform(messages).await })
        })
    }

    /// 自动压缩总开关（读 `CompactionConfig.enabled`）。
    pub fn enabled(&self) -> bool {
        self.lock_config().enabled
    }

    /// 设置自动压缩总开关（对齐 dsh `setCompactionEnabled`）。
    pub fn set_enabled(&self, enabled: bool) {
        self.lock_config().enabled = enabled;
    }

    /// 手动压缩（Forced 门控，越熔断；对应 `compact_now` 命令路径）。
    ///
    /// dsh `compactNow` 语义：全量折叠（边界 = 末尾，含既有边界摘要重折）——
    /// 手动操作表达「压缩历史」的明确意图，auto 路径的保留窗复位会留下近期
    /// 原文，与手动预期不符；不套 E2 判据（压缩历史已尽，无更小可折），压缩
    /// 后余量告警兜底。成功返回摘要文本。
    pub async fn compact_now(&self, messages: &[AgentMessage]) -> Option<String> {
        if messages.is_empty() {
            // Start 发布前守卫：空历史无摘要意义，避免空转的进行态。
            return None;
        }
        self.publish(CompactionEvent::Start { source: Arc::from("manual") });
        let overrides = self.lock_pruned_overrides().clone();
        let view = { let st = self.lock_state(); build_view(&st, messages, &overrides) };
        let pre =
            self.overhead_tokens.load(Ordering::Relaxed).saturating_add(approx_messages_tokens(&view));
        let config = self.lock_config().clone();
        match self.summarize_or_fail(&view, "manual").await {
            Some(summary) => {
                let post =
                    self.commit_boundary(summary.clone(), messages.len(), messages, "manual", pre);
                self.warn_manual_buffer(post, &config);
                Some(summary)
            }
            None => None,
        }
    }

    /// 整窗切换提交（模型主动，不经阈值门控；设计 §5.3 D1/D4）。
    ///
    /// boundary = messages.len()（全史一次折尽，含触发调用的 NewContext 工具
    /// 往返），kind = Handoff，reinject = None；熔断计数不受影响（非压缩管线）。
    /// 无 Start——切换非压缩管线，不发压缩事件（bracket 配对不变量：无 Start
    /// 即无 End；非管线行为无进行态）。
    ///
    /// 返回落盘 payload（含 post 估算）：persist 回调类型为压缩载荷，切换
    /// payload 的落盘由宿主在提交后单写（[`super::append_context_switch_notice`]，
    /// session_run 钩子侧；隐藏审计记录，仅供重启边界恢复，不广播）。
    pub fn commit_context_switch(
        &self,
        messages: &[AgentMessage],
        handoff: &Handoff,
    ) -> PersistedContextSwitch {
        let index = messages.len();
        let boundary_tail = messages
            .last()
            .map(message_boundary_tail)
            .unwrap_or_default();
        let summary = handoff_message(&handoff.note, &handoff.files);
        // post = overhead + 新视图估算（边界 = 全史长度 → 视图仅 [交接 user]，极低）。
        // 整窗折尽：保留段为空，pruned_overrides 无映射对象，空表即可。
        let post_view = build_view(
            &CompactionState {
                boundary: Some(Boundary {
                    summary: summary.clone(),
                    index,
                    kind: BoundaryKind::Handoff,
                    tail: boundary_tail.clone(),
                }),
                ..CompactionState::default()
            },
            messages,
            &BTreeMap::new(),
        );
        let post = self
            .overhead_tokens
            .load(Ordering::Relaxed)
            .saturating_add(approx_messages_tokens(&post_view));
        // Replace 差价立即入账（阶段 A1b，同 commit_boundary 注释）：
        // 整窗一次折尽 [0, index−1]，交接笔记以自身 shadow price 入账。
        let replace = SurfaceEvent::Replace {
            from_seq: 0,
            to_seq: index.saturating_sub(1) as u64,
            summary_price: summary_price_of(&summary, BoundaryKind::Handoff),
        };
        self.lock_meter().fold(&replace);
        self.persist_surface(&[MeterEvent::from(&replace)]);
        // 快照折叠通知（阶段 H2）：整窗折尽后所有 retained slot 置 Gone，
        // 下个 preStep drain 重建非空快照进新窗。
        if let Some(runtime_context) = &self.runtime_context {
            runtime_context.note_folded(index as u64);
        }
        {
            let mut st = self.lock_state();
            st.boundary = Some(Boundary {
                summary,
                index,
                kind: BoundaryKind::Handoff,
                tail: boundary_tail.clone(),
            });
            st.reinject = None;
            st.context_switch_count += 1;
        }
        // 整窗切换非压缩管线（无 Start）：不发压缩事件——bracket 配对不变量
        // 下「无 Start 的 End」违规；context 占比刷新由紧随的 usage_updated
        // 覆盖（切换结果直入下一次请求）。
        PersistedContextSwitch {
            note: handoff.note.clone(),
            files: handoff.files.clone(),
            boundary: index,
            boundary_tail,
            post_tokens: post,
            switched_at: chrono::Utc::now().to_rfc3339(),
        }
    }

    /// assistant 结算入账（阶段 A1b，run sink MessageEnd 接线）：先采样实测
    /// usage（时序约定，见 [`crate::meter`] 模块文档——锚定在「该次请求看到的
    /// 表面」：本消息是请求后首条新增，采样时账面恰为请求输入面），再把本消息
    /// 以 shadow price 折入（seq = 补记游标）。事件批落盘在 meter 锁外（锁纪律）。
    /// Error/Aborted 响应不经此路径（无有效 usage、不落盘，对齐
    /// `estimate_context_tokens` 锚点有效性）；零 usage（input+cache 合计为 0）
    /// 的成功响应同样不采样——保留既有锚点（若曾采样），投影继续以「旧锚点 +
    /// 账面增量」推进，不把实测锚点打成 0（否则门控系统性低估、压缩永不触发）。
    pub fn record_assistant(&self, message: &AgentMessage, usage: &Usage) {
        let seq = self.surface_len.fetch_add(1, Ordering::Relaxed) as u64;
        let pressure = usage
            .input_tokens
            .saturating_add(usage.cache_read)
            .saturating_add(usage.cache_write);
        let sample = (pressure > 0).then_some(MeterEvent::Sample { pressure_tokens: pressure });
        let append = MeterEvent::Append { seq, price: approx_message_tokens(message) };
        {
            let mut meter = self.lock_meter();
            if let Some(sample) = &sample {
                sample.fold(&mut meter);
            }
            append.fold(&mut meter);
        }
        match sample {
            Some(sample) => self.persist_surface(&[sample, append]),
            None => self.persist_surface(&[append]),
        }
    }

    /// 全史 Append 补记（transform 门控前调用）：把自上次账面以来新增的消息
    /// （工具结果 / user / steering）以 shadow price 折入。冷启动带边界（恢复
    /// 会话）先补记全史再对摘要前缀折 Replace——无锚点投影 = 摘要 + 保留段，
    /// 与恢复后真实请求同形（恢复时事件重放见 [`Self::replay_meter`]）。
    fn sync_appends(&self, messages: &[AgentMessage]) {
        let prev = self.surface_len.swap(messages.len(), Ordering::Relaxed);
        if prev >= messages.len() {
            return; // 无新增（异常收缩场景以全史长度重锚，不补记）
        }
        let boundary = self.lock_state().boundary.clone();
        let cold = prev == 0;
        let mut events: Vec<MeterEvent> = Vec::new();
        let mut start = prev;
        if cold {
            if let Some(b) = boundary.filter(|b| b.index > 0) {
                for (seq, msg) in messages.iter().enumerate().take(b.index) {
                    events.push(MeterEvent::Append {
                        seq: seq as u64,
                        price: approx_message_tokens(msg),
                    });
                }
                events.push(MeterEvent::Replace {
                    from_seq: 0,
                    to_seq: b.index as u64 - 1,
                    summary_price: summary_price_of(&b.summary, b.kind),
                });
                start = b.index;
            }
        }
        for (seq, msg) in messages.iter().enumerate().skip(start) {
            events.push(MeterEvent::Append {
                seq: seq as u64,
                price: approx_message_tokens(msg),
            });
        }
        // runtime-context 快照旧价清零（阶段 H2）：视图隐藏同 slot 旧节点后，
        // 账面同步扣减其 shadow price——Replace{seq,seq,0} 与压缩 Replace 事件
        // 同构；已折叠/已清零 seq 的重放扣减为 0（meter 越界钳制），幂等。
        let last_by_slot = last_slot_index(messages);
        for (idx, msg) in messages.iter().enumerate() {
            if let Some(kind) = slot_kind_of(msg) {
                if last_by_slot.get(kind) != Some(&idx) {
                    events.push(MeterEvent::Replace {
                        from_seq: idx as u64,
                        to_seq: idx as u64,
                        summary_price: 0,
                    });
                }
            }
        }
        {
            let mut meter = self.lock_meter();
            for event in &events {
                event.fold(&mut meter);
            }
        }
        self.persist_surface(&events);
    }

    /// 账面对账（裁剪差价收敛）：门控口径恒 = 本轮门控时点视图。
    ///
    /// durable prune（`apply_pruned_entries`）后账面与视图应天然一致（入账与
    /// 写覆盖同源同批）；对账作为收敛兜底保留——覆盖丢失（重启恢复窗口）或
    /// 形态漂移（rewind）时把账面拉回视图实际形态。dsh 无此环节：prune 改写
    /// 持久 route（durable progress），账面与载荷天然一致；ava 在「全史不动」
    /// 裁定下以对账等价实现该不变量。
    ///
    /// 对账规则：曾裁剪 seq（`pruned_seqs`）按本轮视图实际形态重定价——
    /// slot 隐藏 seq 保持 0（隐藏是持久投影，不动）；边界之前的 seq 不动
    /// （Replace 清零是持久折叠效果）；可见 seq 有覆盖按覆盖形态计（视图恒
    /// 为已裁形态）、无覆盖按原文计（图片卸载 seq 的恢复回弹兜底——卸载是
    /// 全局贪心、est 依赖，不可单条精确重放，账面按原文不低估，后续溢出时
    /// offload 幂等重做）。落盘重放与实时 fold 同构，账面价已一致时零事件。
    fn reconcile_view_prices(&self, messages: &[AgentMessage]) {
        let pruned =
            self.pruned_seqs.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        if pruned.is_empty() {
            return;
        }
        let boundary_index =
            self.lock_state().boundary.as_ref().map(|b| b.index).unwrap_or(0);
        let overrides = self.lock_pruned_overrides().clone();
        let last_by_slot = last_slot_index(messages);
        let mut events = Vec::new();
        {
            let mut meter = self.lock_meter();
            for seq in pruned {
                if (seq as usize) < boundary_index {
                    continue;
                }
                let Some(msg) = messages.get(seq as usize) else {
                    continue;
                };
                let visible = match slot_kind_of(msg) {
                    Some(kind) => last_by_slot.get(kind) == Some(&(seq as usize)),
                    None => true,
                };
                let target = if visible {
                    match overrides.get(&(seq as usize)) {
                        Some(covered) => approx_message_tokens(covered),
                        None => approx_message_tokens(msg),
                    }
                } else {
                    0
                };
                if meter.range_price(seq, seq) != target {
                    let event = MeterEvent::Pruned { seq, price: target };
                    event.fold(&mut meter);
                    events.push(event);
                }
            }
        }
        if events.is_empty() {
            return;
        }
        self.persist_surface(&events);
    }

    /// 裁剪覆盖惰性重算（重启恢复路径）：进程内 `pruned_overrides` 由
    /// [`Self::apply_pruned_entries`] 维护（非空即最新）；空表但 `pruned_seqs`
    /// 非空（surface 事件重放后）说明进程重启过——自全史原文确定性重放文本
    /// 裁剪形态（[`replay_prune`]，与 transform 同一规则，幂等）。
    ///
    /// 图片卸载形态不重放：卸载是全局贪心（est 依赖），单条不可精确重放；
    /// 此类 seq 无覆盖，reconcile 按原文价对账、视图回弹，后续溢出时 offload
    /// 幂等重做——与「卸载不持久」的历史行为等价，信息无损。重放后形态若有
    /// 偏差（如原文被外部改写），reconcile 按覆盖形态定价收敛，锚点差分兜底。
    fn ensure_pruned_overrides(&self, messages: &[AgentMessage]) {
        let pruned =
            self.pruned_seqs.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        if pruned.is_empty() {
            return;
        }
        let mut overrides = self.lock_pruned_overrides();
        if !overrides.is_empty() {
            return;
        }
        for seq in pruned {
            let Some(msg) = messages.get(seq as usize) else { continue };
            if let Some(replayed) = replay_prune(msg) {
                overrides.insert(seq as usize, replayed);
            }
        }
        if !overrides.is_empty() {
            tracing::info!(count = overrides.len(), "pruned overrides replayed from history");
        }
    }

    /// 门控投影（`meter_gate` 消费点）：有锚点 = 实测 prompt + 账面增量
    /// （overhead 已含在实测内，不重复计入）；无锚点（run 首轮/刚恢复）=
    /// 账本绝对值 + overhead 兜底。
    fn meter_projected(&self, overhead: u32) -> u32 {
        let meter = self.lock_meter();
        match meter.pressure() {
            Some(_) => meter.projected(),
            None => meter.projected().saturating_add(overhead),
        }
    }

    /// 门控投影的公开观测面（S1 账准验收消费）：与 `meter_gate` 同源口径，
    /// 有锚点 = 实测 prompt + 账面增量，无锚点 = 账本绝对值 + overhead 兜底。
    pub fn projected_tokens(&self, overhead: u32) -> u32 {
        self.meter_projected(overhead)
    }

    /// surface 事件落盘接线（F 阶段装配）：策略账面每次变更后批持久化。
    pub fn set_surface_persist(&self, persist: SurfacePersistFn) {
        *self.surface_persist.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(persist);
    }

    /// surface 事件重放（恢复路径，F 阶段）：按序 fold 复原账本与 Append 游标。
    /// 幂等：账本已有锚点即跳过（恢复只发生一次，进程内重复恢复零开销）；
    /// 无事件旧会话不重放——`sync_appends` cold-start 兜底保持既有语义。
    /// `Pruned` 事件同步恢复 `pruned_seqs`（D5 幂等键的跨进程重建）。
    pub fn replay_meter(&self, events: &[MeterEvent]) {
        let mut surface_len = 0usize;
        {
            let mut meter = self.lock_meter();
            if meter.pressure().is_some() {
                return;
            }
            for event in events {
                event.fold(&mut meter);
                if let MeterEvent::Append { seq, .. } = event {
                    surface_len = surface_len.max(seq.saturating_add(1) as usize);
                }
            }
        }
        self.surface_len.store(surface_len, Ordering::Relaxed);
        self.pruned_seqs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(events.iter().filter_map(|event| match event {
                MeterEvent::Pruned { seq, .. } => Some(*seq),
                _ => None,
            }));
    }

    /// 裁剪入账（D5 seq-keyed）+ 覆盖持久化（dsh durable prune 核心）+ `Pruned`
    /// 事件发布（D6）：视图坐标明细映射到全史 seq（[`visible_seqs_of`]，镜像
    /// build_view 可见性——合成头部占位 + slot 隐藏，ToolResult 恒可见），首次
    /// 裁剪的 seq 折 `MeterEvent::Pruned` 重定价并批落盘；幂等键 `pruned_seqs`
    /// 保证视图重建的重复裁剪不重复扣账。同时把 seq → 最终已裁形态写入
    /// `pruned_overrides`——build_view 重建视图时应用，请求视图与下轮请求视图
    /// 恒同形态，usage 锚点投影恢复成立（事故复盘 2026-10-15 div 400）。旧价
    /// 读自账本（`sync_appends` 已补记），meter 锁外落盘与写覆盖（锁纪律）。
    fn apply_pruned_entries(
        &self,
        by_index: &BTreeMap<usize, PrunedEntry>,
        view: &[AgentMessage],
        messages: &[AgentMessage],
        boundary_index: Option<usize>,
        has_reinject: bool,
        has_pinned: bool,
    ) {
        let (header, visible_seqs) =
            visible_seqs_of(messages, boundary_index, has_reinject, has_pinned);
        let already =
            self.pruned_seqs.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let mut events = Vec::new();
        // (seq, 视图索引)：覆盖写入用（view 已是最终已裁/已卸形态）。
        let mut applied: Vec<(u64, usize)> = Vec::new();
        let mut saved = 0u32;
        {
            let mut meter = self.lock_meter();
            for (index, entry) in by_index {
                let Some(&seq) = visible_seqs.get(index.saturating_sub(header)) else {
                    continue;
                };
                if already.contains(&seq) {
                    continue;
                }
                saved += meter.range_price(seq, seq).saturating_sub(entry.price);
                let event = MeterEvent::Pruned { seq, price: entry.price };
                event.fold(&mut meter);
                events.push(event);
                applied.push((seq, *index));
            }
        }
        if events.is_empty() {
            return;
        }
        // 覆盖写入先于账面落盘：crash 窗口内 override 丢失可由
        // `ensure_pruned_overrides` 自全史确定性重放恢复（账面与覆盖最终一致）。
        {
            let mut overrides = self.lock_pruned_overrides();
            for (seq, index) in &applied {
                if let Some(message) = view.get(*index) {
                    overrides.insert(*seq as usize, message.clone());
                }
            }
        }
        self.persist_surface(&events);
        self.pruned_seqs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(events.iter().filter_map(|event| match event {
                MeterEvent::Pruned { seq, .. } => Some(*seq),
                _ => None,
            }));
        self.publish(CompactionEvent::Prune { count: events.len(), tokens_saved: saved });
    }

    /// surface 事件批落盘（锁外调用：persist 闭包内锁 transcript——meter 锁
    /// 不与任何其他锁嵌套的锁纪律）。
    fn persist_surface(&self, events: &[MeterEvent]) {
        let Some(persist) = self
            .surface_persist
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(Arc::clone)
        else {
            return;
        };
        persist(events);
    }

    /// 上下文占用测量（F 阶段单一出口，plan §F「显示 = 门控同一数」）：meter
    /// 投影 + 窗口分母。三态口径：有锚点 = `pressure + surface −
    /// sampled_surface`（overhead 已含在实测内）；无锚点有账面（恢复重放 /
    /// 进程内补记后）= 账本 + overhead 兜底；无锚点无账面 = `None`（诚实渲染
    /// 未知：新会话首轮前）。取代旧「usage 快照 + 门控估算取大」的双轨散点。
    pub fn measure(&self) -> Option<TokenMeasurement> {
        let (window, overhead) = {
            let config = self.lock_config();
            let stored = self.stored_resolution(&config.model);
            let window = Self::display_window_of(config.window_override, &config.model, stored);
            (window, self.overhead_tokens.load(Ordering::Relaxed))
        };
        let meter = self.lock_meter();
        let used = match meter.pressure() {
            Some(_) => meter.projected(),
            None => {
                let ledger = meter.projected();
                (ledger > 0).then(|| ledger.saturating_add(overhead))?
            }
        };
        drop(meter);
        Some(TokenMeasurement {
            used_tokens: used,
            max_tokens: window,
            used_percent: context_used_percent(used, window),
        })
    }

    /// 窗口覆盖写入（M10 reactive 自愈：错误报文解析出的输入侧真值）。
    pub fn set_window_override(&self, window: u32) {
        self.lock_config().window_override = Some(window);
    }

    /// 实际请求输出预留（dsh 对齐）：`start_run` 在 `config.max_tokens` 定型后
    /// 写入，阈值 / 保留窗派生据此扣减（None 回退 min(模型输出上限, 20K)）。
    pub fn set_output_reserve(&self, reserve: u32) {
        self.lock_config().output_reserve_override = Some(reserve);
    }

    /// 当前生效的输出预留（reactive 换算用）：显式覆盖优先，缺省按模型查表。
    pub fn output_reserve(&self) -> u32 {
        let config = self.lock_config();
        config
            .output_reserve_override
            .unwrap_or_else(|| super::tokens::output_reserve(&config.model))
    }

    /// 窗口契约解析种子（阶段 B 装配接线）：装配期 / 恢复期以解析结果写入，
    /// 模型键控。此后 [`Self::input_window`] / [`Self::measure`] /
    /// [`Self::resolved_threshold`] 在模型匹配时一律读它（换模型瞬间分母跟随）。
    pub fn set_window_resolution(&self, model: &str, resolution: WindowResolution) {
        *self.lock_window_resolution() = Some((model.to_string(), resolution));
    }

    /// 模型匹配的已存解析（不匹配 / 未种子 → `None`，回退旧链）。
    fn stored_resolution(&self, model: &str) -> Option<WindowResolution> {
        self.lock_window_resolution()
            .as_ref()
            .filter(|(m, _)| m == model)
            .map(|(_, res)| *res)
    }

    /// 生效输入窗口（门控派生分母）：reactive 自愈覆盖（输入侧真值）> 窗口契约
    /// 解析（总窗口 − 输出预留）> 旧链（静态表 / 默认派生）。
    ///
    /// 内部获取 config 锁：仅限调用方**未持有** config 锁的入口；持锁路径
    /// （如持 config guard 传参的 [`Self::resolved_threshold`])须走纯函数
    /// [`Self::resolved_input_window_of`]，否则 Mutex 重入死锁。
    fn resolved_input_window(&self, model: &str) -> u32 {
        let stored = self.stored_resolution(model);
        let overrides = {
            let config = self.lock_config();
            WindowOverrides {
                window: config.window_override,
                reserve: config.output_reserve_override,
            }
        };
        Self::resolved_input_window_of(overrides, model, stored)
    }

    /// UI 占比分母窗口：reactive 自愈真值（输入侧实测）> 窗口契约解析（真实
    /// 配置窗口，标称直读不折算）> 旧链（静态表直读）。自愈真值来自供应商
    /// 错误报文，权威性高于本地静态/契约口径，与门控派生
    /// [`Self::resolved_input_window`] 同优先级。阈值派生另走
    /// [`Self::resolved_input_window`]。
    ///
    /// 锁纪律同 [`Self::resolved_input_window`]。
    fn display_window(&self, model: &str) -> u32 {
        let stored = self.stored_resolution(model);
        let override_window = self.lock_config().window_override;
        Self::display_window_of(override_window, model, stored)
    }

    /// 生效输入窗口（纯函数无锁，供持 config 锁路径复用）。预留取实际请求值
    /// （`overrides.reserve`，dsh 对齐）优先，缺省回退 min(模型输出上限, 20K)。
    fn resolved_input_window_of(
        overrides: WindowOverrides,
        model: &str,
        stored: Option<WindowResolution>,
    ) -> u32 {
        if let Some(w) = overrides.window.filter(|w| *w > 0) {
            return w;
        }
        let effective = |nominal: u32| match overrides.reserve {
            Some(reserve) => effective_input_window_with(nominal, reserve),
            None => effective_input_window(nominal, model),
        };
        if let Some(res) = stored {
            return effective(res.window);
        }
        effective(get_context_window(model))
    }

    /// UI 占比分母窗口（纯函数无锁，供持 config 锁路径复用）。优先级：
    /// reactive 自愈真值 > 窗口契约解析 > 标称直读。
    fn display_window_of(window_override: Option<u32>, model: &str, stored: Option<WindowResolution>) -> u32 {
        if let Some(w) = window_override.filter(|w| *w > 0) {
            return w;
        }
        if let Some(res) = stored {
            return res.window;
        }
        context_display_window(None, model)
    }

    /// 每请求窗口登记（prepare_request 挂点，阶段 B）：比较最近登记键
    /// （provider/model/窗口/来源任一变化才重复落盘）；模型不匹配（切换/覆写）
    /// 时以静态表/默认就地重解析并写入存储（分母跟随；显式口径由下次装配种子
    /// 刷新）；`Default` 来源附 per-model 一次性前端告警。无变化 → `None` 零开销。
    pub fn register_window(&self, provider: &str, model: &str) -> Option<WindowRegistration> {
        let resolution = match self.stored_resolution(model) {
            Some(res) => res,
            None => {
                // 静态表 / 默认重解析（策略无 DB 访问；显式口径由装配种子负责）。
                let res = self.window_resolver.resolve(model, None);
                *self.lock_window_resolution() = Some((model.to_string(), res));
                res
            }
        };
        let record = RequestContextRecord {
            provider: provider.to_string(),
            model: model.to_string(),
            context_window: resolution.window,
            source: resolution.source,
        };
        let mut last = self.lock_last_registered();
        let changed = *last != Some(record.clone());
        if changed {
            *last = Some(record.clone());
        }
        drop(last);
        changed.then_some(WindowRegistration { context: record })
    }

    /// 溢出闩置位（M10 reactive 自愈接线：sink 错误路径识别 prompt_too_long
    /// 后调用）；下次 transform 门控消费后自动清零（一次性信号）。
    pub fn mark_overflow(&self) {
        self.overflow_latch.store(true, Ordering::Relaxed);
    }

    /// 固定开销刷新（M10c 装配接线）：句柄构造时工具面未装配，先建零值，
    /// `start_run` 装配后以 `estimate_overhead(system_prompt, tools_json_bytes)` 刷新。
    pub fn set_overhead_tokens(&self, tokens: u32) {
        self.overhead_tokens.store(tokens, Ordering::Relaxed);
    }

    /// 原请求上下文刷新（KV cache 前缀复用）：`start_run` 装配后与
    /// [`Self::set_overhead_tokens`] 并排调用；convert 保持构造时的同源实例。
    pub fn set_request_context(&self, system: Option<String>, tools: Vec<ToolDefinition>) {
        let mut ctx = self.lock_request_ctx();
        *ctx = Arc::new(CompactionRequestContext {
            system,
            tools,
            convert: ctx.convert.clone(),
        });
    }

    /// 恢复落盘状态（M10c 会话恢复路径）：`CompactionState::from_persisted`
    /// 校验通过后写回边界/计数；指纹不符或越界（`None`）保守回退全史现状。
    pub fn restore_state(&self, state: CompactionState) {
        *self.lock_state() = state;
    }

    /// 边界代数（只读观测）：压缩与整窗切换提交的累计代数（两项求和）。
    /// ContextBudget 提醒以此作 digest 代数——任一提交推进边界后，同档提醒
    /// 自动重武装（等价旧 claim_token_budget_reminder 的 latch 清空语义）。
    pub fn boundary_generation(&self) -> u32 {
        let st = self.lock_state();
        st.compaction_count.saturating_add(st.context_switch_count)
    }

    /// UI 占比分母窗口（真实窗口口径：窗口契约解析 > 覆盖直通 > 标称直读，
    /// 不折算）；run sink 事件 context 分母同源。阈值派生另走
    /// [`Self::resolved_input_window`]。
    pub fn input_window(&self, model: &str) -> u32 {
        self.display_window(model)
    }

    // ---- 管线（hook 闭包内；两段式：确定性段 → 折叠段，设计 §4.1）----

    async fn transform(&self, messages: Vec<AgentMessage>) -> Vec<AgentMessage> {
        // 时间刻度：本次门控时的全史长度。下次调用时作为锚点搜索下界的换算基准
        // （只认上次门控之后新增消息里的响应，见下方 anchor_from 注释）。
        let last_seen_prev = self.last_seen_len.swap(messages.len(), Ordering::Relaxed);
        // 账本补记（阶段 A1b）：门控前把自上次请求以来新增的消息折入表面账本
        // （禁用路径也补记，保证 meter_gate 开启瞬间账本与全史同相）。
        self.sync_appends(&messages);
        // 裁剪覆盖惰性重算（重启恢复）：surface 重放恢复 pruned_seqs 后、
        // 门控与对账前，把文本裁剪覆盖自全史重放补齐（durable prune 的重启
        // 恢复半边；进程内由 apply_pruned_entries 维护，此处空表时才重算）。
        self.ensure_pruned_overrides(&messages);
        // 账面对账：裁剪差价收敛，门控口径恒 = 本轮门控时点视图（视图恒为
        // 已裁形态，见 `reconcile_view_prices`）。
        self.reconcile_view_prices(&messages);
        let config = self.lock_config().clone();
        if !config.enabled {
            return messages;
        }
        let threshold = self.resolved_threshold(&config);

        // 视图基线 + 边界失效守卫：index 越界或尾部指纹不符（活跃链组成变化
        // rewind/血缘分叉）时按指纹重定位边界 index（对齐 dsh 按消息身份定位
        // 边界，位置坐标只是缓存）；定位失败丢弃边界，保守回退全史（宁多耗
        // token 不丢上下文）。重定位后 meter 账面的 seq 坐标随最新列表漂移，
        // shadow price 即估计、下次实测采样差分清零，不做特殊补偿。
        // 裁剪覆盖快照（dsh durable prune）：短锁 clone（表小，十几条量级），
        // 请求视图与下轮请求视图恒为已裁形态，投影与发送载荷不再脱节。
        let pruned_overrides = self.lock_pruned_overrides().clone();
        let (mut boundary_index, mut view, has_reinject, has_pinned) = {
            let mut st = self.lock_state();
            if let Some(b) = st.boundary.as_mut() {
                let matched = b.index <= messages.len()
                    && (b.tail.is_empty()
                        || messages
                            .get(b.index.saturating_sub(1))
                            .map(message_boundary_tail)
                            .as_deref()
                            == Some(b.tail.as_str()));
                if !matched {
                    match relocate_boundary_index(&b.tail, &messages) {
                        Some(index) => b.index = index,
                        None => st.boundary = None,
                    }
                }
            }
            if st.boundary.as_ref().is_some_and(|b| b.index > messages.len()) {
                st.boundary = None;
            }
            let index = st.boundary.as_ref().map(|b| b.index);
            let has_reinject = st.reinject.is_some();
            let has_pinned = view_pinned_text(&st, &messages).is_some();
            let view = build_view(&st, &messages, &pruned_overrides);
            (index, view, has_reinject, has_pinned)
        };
        // 门控估算（canonical 口径，`estimate_context_tokens`）：usage 锚点为主，
        // 本地估算只算增量——锚点值 = 末次响应的 prompt 侧实测（含 system/工具/
        // 全部历史）+ 其 output + 其后 trailing 增量；误差不随会话长度累积。
        // 锚点时间有效性：has_boundary 时全史位置 p 的消息在 view 索引
        // p - index + 1 + 头部占位（摘要头 1 位 + 重注入? + pinned? 各占 1 位），
        // 要求 p ≥ last_seen_prev 且排除头部占位消息（view 索引 ≥ 1）——压缩
        // commit 前保留段的旧口径 usage（含被摘要历史）不作为锚点；无边界时视图
        // 只增不减，历史响应恒有效。
        let anchor_from = match boundary_index {
            Some(idx) => last_seen_prev
                .saturating_sub(idx)
                .saturating_add(1)
                .saturating_add(usize::from(has_reinject))
                .saturating_add(usize::from(has_pinned))
                .max(1),
            None => last_seen_prev,
        };
        let overhead = self.overhead_tokens.load(Ordering::Relaxed);
        let pre = if config.meter_gate {
            // 账本投影门控（阶段 A1b shadow）：「下一个请求的 prompt 会是多大」
            // 的唯一数——实测锚点 + 账面增量（压缩 Replace 差价即时反映）。
            let projected = self.meter_projected(overhead);
            // 对账（shadow 验收）：与旧口径（usage 锚点式全量重算）偏差超 ±15%
            // 告警，供 A 阶段验收判定账本健康度；恢复/卸载等冷启动窗口的瞬时
            // 偏差属预期（下个实测采样差分清零）。
            let legacy = estimate_context_tokens(&view, anchor_from, overhead);
            let (lo, hi) = (projected.min(legacy), projected.max(legacy));
            if hi > 0 && (hi - lo) as u64 * 100 > hi as u64 * 15 {
                tracing::warn!(projected, legacy, "meter 投影与旧口径估算偏差超 ±15%");
            }
            projected
        } else {
            estimate_context_tokens(&view, anchor_from, overhead)
        };
        // 溢出闩消费（一次性）：自愈后的首个请求无条件走压缩管线——估算口径
        // 在图片/base64 场景可能仍低估，不能依赖 Measured 判定放行。
        let overflow = self.overflow_latch.swap(false, Ordering::Relaxed);
        if pre < threshold && !overflow {
            return view; // Measured 门控：未超限放行（口径与发送内容同源）
        }
        // 熔断（0 = 禁用自动压缩；达限跳过管线，请求照发靠 M10 reactive 兜底）。
        {
            let st = self.lock_state();
            if config.max_consecutive_failures == 0
                || st.consecutive_failures >= config.max_consecutive_failures
            {
                return view;
            }
        }
        // prune-first（E1，dsh `compactIfNeeded` 两路径共用语义：pressure 阈值
        // 与 context-overflow 触发的压缩均先确定性裁剪——工具结果文本裁剪 →
        // 图片卸载，均为无模型调用的视图级修复，入窗即放行（dsh「prune 即
        // durable progress、直接 retry」）。裁剪经 seq-keyed 入账（D5，重定价）、
        // `pruned_overrides` 持久化（durable prune，下轮不回弹）与 Pruned 事件
        // 发布（D6）。不发布 Started——未进摘要管线即无「Started 必有终态」
        // 义务，仅 tracing 留痕。
        let trigger = if overflow { "context-overflow" } else { "pressure" };
        let (pruned, pruned_entries) = prune_tool_results(&view);
        if !pruned_entries.is_empty() {
            view = pruned;
        }
        let (offloaded, offload_entries) = offload_images_until_fit(
            &view,
            self.overhead_tokens.load(Ordering::Relaxed),
            threshold,
        );
        // 明细合并（同视图索引 offload 形态覆盖 prune 形态——prune+卸载合并
        // 形态即最终发送形态，入账与覆盖均以它为准）。
        let mut by_index: BTreeMap<usize, PrunedEntry> =
            pruned_entries.into_iter().map(|entry| (entry.index, entry)).collect();
        if !offload_entries.is_empty() {
            for entry in offload_entries {
                by_index.insert(entry.index, entry);
            }
            view = offloaded;
        }
        if !by_index.is_empty() {
            // durable 化：seq-keyed 入账 + pruned_overrides 持久化（下轮
            // build_view 应用，裁剪不再回弹，投影与发送载荷同形态）。
            self.apply_pruned_entries(
                &by_index,
                &view,
                &messages,
                boundary_index,
                has_reinject,
                has_pinned,
            );
            let est = self
                .overhead_tokens
                .load(Ordering::Relaxed)
                .saturating_add(approx_messages_tokens(&view));
            if est < threshold {
                tracing::info!(trigger, pre, est, "prune resolved: 确定性裁剪后入窗");
                return view;
            }
        }
        self.publish(CompactionEvent::Start { source: Arc::from("auto") });
        // 折叠段「复位到保留窗」（dsh compactionRetries 重选区循环，§4.1）：
        // 选区（尾部计价圈定保留窗；溢出闩 retain=0 强制全折）→ 摘要 → E2
        // 前进判据 → 提交 → 重估；任一轮入窗即返回，无可折（整段装进保留窗 /
        // 资格不足）落零缩减终态，E2 拒绝 / 摘要失败立即终止计熔断。
        let input_window = self.resolved_input_window(&config.model);
        let retain_tokens =
            if overflow { 0 } else { retain_window_tokens(input_window, config.retain_ratio) };
        let mut committed = false;
        for _attempt in 0..=config.compaction_retries {
            // from 在循环体内重算：commit 后边界推进，下轮自新边界起重选区
            //（同一区间重复折叠防护）。
            let from = boundary_index.unwrap_or(0);
            let Some(cutoff) =
                select_fold_range(&messages, from, retain_tokens, config.min_fold_tokens)
            else {
                break;
            };
            // 摘要输入 = 当前视图（已过 E1 prune/offload）投影至 cutoff 的前缀：
            // 头部合成（opener/reinject/pinned）+ 保留段 [boundary..cutoff) 投影。
            let input_end =
                { let st = self.lock_state(); view_prefix_end(&st, &messages, cutoff) };
            let Some(summary) = self.summarize_or_fail(&view[..input_end], "auto").await else {
                // 失败/取消：管线终止，返回当前视图（E1 裁剪已生效）。
                return view;
            };
            if !self.summary_advances(&summary, &messages, from, cutoff) {
                // 前进判据拒绝（dsh replaceGeneration throw 的等价落点）：
                // 不提交，failed 终态 + 计熔断（「Start 必有 End」由 failed
                // 闭环；重试节流交给熔断阈值）。
                let failures = {
                    let mut st = self.lock_state();
                    st.consecutive_failures += 1;
                    st.consecutive_failures
                };
                tracing::warn!(
                    source = "auto",
                    consecutive_failures = failures,
                    from,
                    cutoff,
                    "摘要未前进（不小于被折叠区间账面价），拒绝提交"
                );
                self.publish(CompactionEvent::End {
                    outcome: CompactionOutcome::Failed,
                    reason: Some(Arc::from("summary not smaller than folded range")),
                    pre_compact_tokens: 0,
                    post_compact_tokens: 0,
                    messages_summarized: 0,
                    context: None,
                });
                return view;
            }
            self.commit_boundary(summary, cutoff, &messages, "auto", pre);
            committed = true;
            boundary_index = Some(cutoff);
            view = { let st = self.lock_state(); build_view(&st, &messages, &pruned_overrides) };
            let est = self
                .overhead_tokens
                .load(Ordering::Relaxed)
                .saturating_add(approx_messages_tokens(&view));
            if est < threshold {
                return view;
            }
        }
        if committed {
            // 有 durable progress 但重试耗尽仍超阈：Finished 已随提交发布，
            // 放行靠 reactive 兜底（dsh「部分前进也算 progress」语义）。
            return view;
        }
        // 无可折叠区间：零缩减终态维持「Started 必有终态」。
        self.finish_unchanged(pre);
        view
    }

    /// 生效压缩阈值：派生（buffer 扣减式，见 tokens）+ 显式配置只下调。
    /// 窗口分母走纯函数 [`Self::resolved_input_window_of`]（reactive 覆盖 > 契约
    /// 解析 > 旧链）；调用方常持 config guard 传参，此处禁止再获取 config 锁。
    fn resolved_threshold(&self, config: &CompactionConfig) -> u32 {
        let stored = self.stored_resolution(&config.model);
        let window = Self::resolved_input_window_of(
            WindowOverrides {
                window: config.window_override,
                reserve: config.output_reserve_override,
            },
            &config.model,
            stored,
        );
        let derived = auto_compact_threshold_for_window(window);
        match config.threshold_override {
            Some(cfg) => cfg.min(derived),
            None => derived,
        }
    }

    /// 摘要调用 + 取消竞速 + 记账：取消 → End{cancelled}（不计失败）；
    /// 失败 → End{failed} + 熔断 +1。
    async fn summarize_or_fail(&self, to_summarize: &[AgentMessage], source: &str) -> Option<String> {
        // 快照克隆（Arc）：不持锁跨 await。
        let ctx = Arc::clone(&self.lock_request_ctx());
        tokio::select! {
            _ = self.cancel.cancelled() => {
                self.publish(CompactionEvent::End {
                    outcome: CompactionOutcome::Cancelled,
                    reason: None,
                    pre_compact_tokens: 0,
                    post_compact_tokens: 0,
                    messages_summarized: 0,
                    context: None,
                });
                None
            }
            summary = self.summarizer.compact(to_summarize, &ctx) => match summary {
                Some(s) => Some(s),
                None => {
                    let failures = {
                        let mut st = self.lock_state();
                        st.consecutive_failures += 1;
                        st.consecutive_failures
                    };
                    tracing::warn!(source, consecutive_failures = failures, "压缩摘要调用失败");
                    self.publish(CompactionEvent::End {
                        outcome: CompactionOutcome::Failed,
                        reason: Some(Arc::from("summary unavailable")),
                        pre_compact_tokens: 0,
                        post_compact_tokens: 0,
                        messages_summarized: 0,
                        context: None,
                    });
                    None
                }
            },
        }
    }

    /// E2「摘要必须前进」判据（对齐 dsh replaceGeneration 语义，region.ts
    /// `framedSummaryTokenCount >= shadowedRouteTokenCount → throw`）：框架
    /// 摘要价（视图占位 user 计价，与 Replace 入账同源）须**严格小于**被折叠
    /// 区间 `[from, index)` 的账面价才允许提交。区间价从 meter 账本读取
    /// （`range_price`，与 Replace 扣减同一数据源）；账本冷启动（区间无在账价，
    /// 如恢复会话 meter 未重放）以本地近似估算兜底——ava 前缀边界模型对 dsh
    /// 任意区间替换语义的容忍差异（裁定记录）。
    fn summary_advances(
        &self,
        summary: &str,
        messages: &[AgentMessage],
        from: usize,
        index: usize,
    ) -> bool {
        let summary_price = summary_price_of(summary, BoundaryKind::Compacted);
        let metered =
            self.lock_meter().range_price(from as u64, index.saturating_sub(1) as u64);
        let folded = if metered > 0 {
            metered
        } else if from < index && index <= messages.len() {
            approx_messages_tokens(&messages[from..index])
        } else {
            0
        };
        summary_price < folded
    }

    /// 零缩减终态（无可折叠区间）：维持「Start 必有 End」bracket 不变量。
    fn finish_unchanged(&self, pre: u32) {
        self.publish(CompactionEvent::End {
            outcome: CompactionOutcome::Completed,
            reason: None,
            pre_compact_tokens: pre,
            post_compact_tokens: pre,
            messages_summarized: 0,
            context: self.measure().map(Into::into),
        });
    }

    /// 摘要成功落定：边界更新 + 熔断清零 + persist 落盘（同持锁区间先更状态后调回调，
    /// 杜绝「状态已变、落盘丢失」窗口，设计 §4.5）→ Summary（uuid 同源）→ End；
    /// 返回 post。
    fn commit_boundary(
        &self,
        summary: String,
        index: usize,
        messages: &[AgentMessage],
        source: &str,
        pre: u32,
    ) -> u32 {
        let boundary_tail = messages
            .get(index.checked_sub(1).unwrap_or(usize::MAX))
            .map(message_boundary_tail)
            .unwrap_or_default();
        // 折叠条数 = 新边界 − 既有边界（sessionMemory/full 各级折叠均为边界推进）。
        let prev_index =
            self.lock_state().boundary.as_ref().map(|b| b.index).unwrap_or(0);
        let messages_summarized = index.saturating_sub(prev_index);
        // Replace 差价立即入账（阶段 A1b）：投影无需等待下一响应实测即反映
        // 压缩（验收②）。既有边界的旧摘要价为视图占位、不在被替换 seq 内，
        // 其残留价在锚点差分中恒相消（surface 与 sampled_surface 同含），仅
        // 无锚点窗口可见——量级为单条摘要价，可接受（恢复时事件重放兜底）。
        let replace = SurfaceEvent::Replace {
            from_seq: prev_index as u64,
            to_seq: index.saturating_sub(1) as u64,
            summary_price: summary_price_of(&summary, BoundaryKind::Compacted),
        };
        self.lock_meter().fold(&replace);
        self.persist_surface(&[MeterEvent::from(&replace)]);
        // 快照折叠通知（阶段 H2）：历史提交已把 seq < prev_index 的 retained
        // 置 Gone，此处 note_folded(index) 恰标记本次新折叠段 [prev_index,
        // index) 内的 slot——下个 preStep drain 重建（保留段 slot 不受影响）。
        if let Some(runtime_context) = &self.runtime_context {
            runtime_context.note_folded(index as u64);
        }
        // 重注入收集（cc post-compact restoration）：无材料为 None（payload 缺省）。
        let reinject = collect_reinject(messages, index, &self.ws_root);
        // post = overhead + 新视图估算（边界更新后的 [摘要 user, 重注入?] + messages[index..]）。
        // 保留段（seq ≥ index）的裁剪覆盖仍有效，post 估算按已裁形态计。
        let overrides = self.lock_pruned_overrides().clone();
        let post_view = build_view(
            &CompactionState {
                boundary: Some(Boundary {
                    summary: summary.clone(),
                    index,
                    kind: BoundaryKind::Compacted,
                    tail: boundary_tail.clone(),
                }),
                reinject: reinject.clone(),
                ..CompactionState::default()
            },
            messages,
            &overrides,
        );
        let post = self.overhead_tokens.load(Ordering::Relaxed).saturating_add(approx_messages_tokens(&post_view));
        let mut payload = PersistedCompaction {
            summary: summary.clone(),
            boundary: index,
            boundary_tail: boundary_tail.clone(),
            source: Arc::from(source),
            compaction_count: 0,
            pre_tokens: pre,
            post_tokens: post,
            compacted_at: chrono::Utc::now().to_rfc3339(),
            messages_summarized,
            reinject: reinject.clone(),
        };
        let uuid = {
            let mut st = self.lock_state();
            st.boundary = Some(Boundary {
                summary: summary.clone(),
                index,
                kind: BoundaryKind::Compacted,
                tail: boundary_tail,
            });
            st.reinject = reinject;
            st.consecutive_failures = 0;
            st.compaction_count += 1;
            payload.compaction_count = st.compaction_count;
            (self.persist)(&payload)
        };
        self.publish(CompactionEvent::Summary {
            text: Arc::from(summary.as_str()),
            messages_summarized,
            pre_tokens: pre,
            post_tokens: post,
            uuid,
        });
        self.publish(CompactionEvent::End {
            outcome: CompactionOutcome::Completed,
            reason: None,
            pre_compact_tokens: pre,
            post_compact_tokens: post,
            messages_summarized,
            context: self.measure().map(Into::into),
        });
        post
    }

    /// 手动压缩后余量告警（cc `MANUAL_COMPACT_BUFFER_TOKENS` 语义）：post 仍超
    /// `input_window − 3000` 时 warn——手动压缩不拒绝、只提醒（压缩历史已尽）。
    fn warn_manual_buffer(&self, post: u32, config: &CompactionConfig) {
        let window = self.resolved_input_window(&config.model);
        let limit = window.saturating_sub(MANUAL_COMPACT_BUFFER_TOKENS);
        if post > limit {
            tracing::warn!(post, limit, "手动压缩后仍逼近上下文窗口上限");
        }
    }

    fn publish(&self, event: CompactionEvent) {
        (self.emit)(&event);
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, CompactionState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_config(&self) -> std::sync::MutexGuard<'_, CompactionConfig> {
        self.config.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_request_ctx(&self) -> std::sync::MutexGuard<'_, Arc<CompactionRequestContext>> {
        self.request_ctx.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_window_resolution(&self) -> std::sync::MutexGuard<'_, Option<(String, WindowResolution)>> {
        self.window_resolution.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_last_registered(&self) -> std::sync::MutexGuard<'_, Option<RequestContextRecord>> {
        self.last_registered.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_meter(&self) -> std::sync::MutexGuard<'_, MeterState> {
        self.meter.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_pruned_overrides(&self) -> std::sync::MutexGuard<'_, BTreeMap<usize, AgentMessage>> {
        self.pruned_overrides.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// 边界摘要的 shadow price：摘要以「视图占位 user 消息」（呈现模板包裹后）
/// 计价，不入全史 seq（呈现模板与 [`build_view`] 同源）。
fn summary_price_of(summary: &str, kind: BoundaryKind) -> u32 {
    let opener = match kind {
        BoundaryKind::Compacted => get_compact_user_summary_message(summary, None),
        BoundaryKind::Handoff => summary.to_string(),
    };
    approx_message_tokens(&AgentMessage::user_text(opener))
}

/// 重建请求视图：边界存在 → `[摘要 user, 重注入 meta 消息?] + messages[index..]`；
/// 否则全量。重注入材料以 `<system-reminder>` 框架包裹（`user_meta_text`，模型
/// 可见、前端不渲染）——视图层合成不落盘，与 cc post-compact restoration 同构，
/// 预算由 [`super::reinject::POST_COMPACT_TOKEN_BUDGET`] 独立管控（不经提醒总线：
/// 材料体量远超总线全局预算，且压缩当次请求即须生效）。
///
/// runtime-context 快照同 slot 唯一投影（阶段 H2）：全史中每 slot 仅保留最后
/// 一条，旧节点隐藏——模型可见性等价 dsh replace-in-place（KV 分叉点 = 旧快照
/// 位置），meter 旧价由 `sync_appends` 以 `Replace{seq,seq,0}` 同步清零。
fn build_view(
    state: &CompactionState,
    messages: &[AgentMessage],
    overrides: &BTreeMap<usize, AgentMessage>,
) -> Vec<AgentMessage> {
    // 裁剪覆盖应用（dsh durable prune）：视图消息取覆盖形态（已裁），全史
    // 原文不动。覆盖键 = 全史 seq，与 keep 过滤（slot 可见性）独立。
    let rendered = |seq: usize, message: &AgentMessage| -> AgentMessage {
        overrides.get(&seq).cloned().unwrap_or_else(|| message.clone())
    };
    let last_by_slot = last_slot_index(messages);
    let keep = |idx: usize, message: &AgentMessage| match slot_kind_of(message) {
        Some(kind) => last_by_slot.get(kind) == Some(&idx),
        None => true,
    };
    match &state.boundary {
        Some(b) if b.index <= messages.len() => {
            let hidden = messages[b.index..]
                .iter()
                .enumerate()
                .filter(|(offset, message)| !keep(offset + b.index, message))
                .count();
            // pinned user（D3）：最后一条非 meta user 已折入边界之前 → 原文
            // 回挂视图头部（`user_meta_text` 承载，模型可见前端不渲染），长
            // 压缩后模型仍直接看到当前任务请求；零 payload 变更。
            let pinned = view_pinned_text(state, messages);
            let extra = usize::from(state.reinject.is_some()) + usize::from(pinned.is_some());
            let mut view = Vec::with_capacity(messages.len() - b.index + 1 + extra - hidden);
            // 呈现模板按边界种类分流（D7）：压缩边界走 cc「续接摘要」包裹模板；
            // 交接边界 summary 即 handoff_message 渲染产物，原样入列。
            let opener = match b.kind {
                BoundaryKind::Compacted => get_compact_user_summary_message(&b.summary, None),
                BoundaryKind::Handoff => b.summary.clone(),
            };
            view.push(AgentMessage::user_text(opener));
            if let Some(att) = &state.reinject {
                view.push(AgentMessage::user_meta_text(wrap_system_reminder(
                    &reinject_message_text(att),
                )));
            }
            if let Some(text) = pinned {
                view.push(AgentMessage::user_meta_text(text));
            }
            view.extend(
                messages[b.index..]
                    .iter()
                    .enumerate()
                    .filter(|(offset, message)| keep(offset + b.index, message))
                    .map(|(offset, message)| rendered(offset + b.index, message)),
            );
            view
        }
        _ => messages
            .iter()
            .enumerate()
            .filter(|(idx, message)| keep(*idx, message))
            .map(|(idx, message)| rendered(idx, message))
            .collect(),
    }
}

/// slot 快照识别：meta user 消息且框架文本带 `slot` 标记。防仿冒由 meta 标记
/// 把关（用户原文 `meta = false`，模型无法向上下文注入消息）。
fn slot_kind_of(message: &AgentMessage) -> Option<&str> {
    let AgentMessage::User(u) = message else {
        return None;
    };
    if !u.meta {
        return None;
    }
    let Some(InputContentBlock::Text { text }) = u.content.first() else {
        return None;
    };
    parse_slot_reminder(text)
}

/// 各 slot 在全史中的最后一条索引（同 slot 唯一投影的保留集）。
fn last_slot_index(messages: &[AgentMessage]) -> HashMap<&str, usize> {
    let mut last = HashMap::new();
    for (idx, message) in messages.iter().enumerate() {
        if let Some(kind) = slot_kind_of(message) {
            last.insert(kind, idx);
        }
    }
    last
}

/// 视图坐标 → 全史 seq 映射（镜像 build_view 可见性）：boundary 存在时视图
/// = `[摘要 user, 重注入?, pinned?]` 头部占位 + `messages[tail_from..]`（slot
/// 隐藏过滤后）；否则全量。返回（头部占位数，可见全史 seq 升序），裁剪明细
/// 的视图索引减 header 索引可见 seq（`apply_pruned_entries` 数据源）。
fn visible_seqs_of(
    messages: &[AgentMessage],
    boundary_index: Option<usize>,
    has_reinject: bool,
    has_pinned: bool,
) -> (usize, Vec<u64>) {
    let (header, tail_from) = match boundary_index {
        Some(b) if b <= messages.len() => {
            (1 + usize::from(has_reinject) + usize::from(has_pinned), b)
        }
        _ => (0, 0),
    };
    let last_by_slot = last_slot_index(messages);
    let visible_seqs: Vec<u64> = (tail_from..messages.len())
        .filter(|&seq| {
            slot_kind_of(&messages[seq]).is_none_or(|kind| last_by_slot.get(kind) == Some(&seq))
        })
        .map(|seq| seq as u64)
        .collect();
    (header, visible_seqs)
}

/// pinned user 文本（视图头部合成条件，D3）：仅 Compacted 边界且最后一条
/// 非 meta user 已折入边界之前时返回其原文；其余形态（Handoff / 无边界 /
/// 活跃请求仍在保留段）不合成。
fn view_pinned_text(state: &CompactionState, messages: &[AgentMessage]) -> Option<String> {
    let b = state.boundary.as_ref()?;
    if b.kind != BoundaryKind::Compacted || b.index > messages.len() {
        return None;
    }
    pinned_user_text(messages, b.index)
}

/// 折叠边界 cutoff（全史坐标）→ 当前视图（已过 E1 裁剪）中的摘要输入末端
/// 索引：头部合成（opener 1 + reinject? + pinned?）+ 保留段投影
/// `[boundary..cutoff)` 条数。
///
/// 取代旧 `view_fold_end`（漏计 reinject 占位与 slot 隐藏消息，两类
/// off-by-one）。前置条件：cutoff > boundary.index（[`select_fold_range`]
/// 保证 `cutoff > from`）。
fn view_prefix_end(state: &CompactionState, messages: &[AgentMessage], cutoff: usize) -> usize {
    let last_by_slot = last_slot_index(messages);
    let keep = |idx: usize| match slot_kind_of(&messages[idx]) {
        Some(kind) => last_by_slot.get(kind) == Some(&idx),
        None => true,
    };
    match &state.boundary {
        Some(b) if b.index <= cutoff && b.index <= messages.len() => {
            let pinned = view_pinned_text(state, messages).is_some();
            let kept = (b.index..cutoff).filter(|idx| keep(*idx)).count();
            1 + usize::from(state.reinject.is_some()) + usize::from(pinned) + kept
        }
        _ => (0..cutoff).filter(|idx| keep(*idx)).count(),
    }
}

/// 按边界尾部指纹从后往前重定位边界 index：活跃链组成变化（rewind/血缘分叉）
/// 后持久 boundary.index 的位置坐标失效，指纹匹配最后一条同文本消息（+1 为
/// 边界）。空指纹（旧持久形态 serde default）不可定位，返回 None 保守回退全史。
fn relocate_boundary_index(tail: &str, messages: &[AgentMessage]) -> Option<usize> {
    if tail.is_empty() {
        return None;
    }
    messages
        .iter()
        .enumerate()
        .rev()
        .find(|(_, msg)| message_boundary_tail(msg) == tail)
        .map(|(pos, _)| pos + 1)
}

/// 消息文本指纹（前缀 256 字符；落盘边界恢复校验，见 [`PersistedCompaction::boundary_tail`]）。
fn message_boundary_tail(msg: &AgentMessage) -> String {
    let mut text = String::new();
    match msg {
        AgentMessage::User(u) => {
            for b in &u.content {
                if let InputContentBlock::Text { text: t } = b {
                    text.push_str(t);
                    text.push('\n');
                }
            }
        }
        AgentMessage::Assistant(a) => {
            for b in &a.content {
                if let ContentBlock::Text { text: t } = b {
                    text.push_str(t);
                    text.push('\n');
                }
            }
        }
        AgentMessage::ToolResult(tr) => {
            for b in &tr.content {
                if let ContentBlock::Text { text: t } = b {
                    text.push_str(t);
                    text.push('\n');
                }
            }
        }
        // `#[non_exhaustive]` 外部枚举需通配分支；Custom 无文本投影。
        _ => {}
    }
    text.chars().take(256).collect()
}

#[cfg(test)]
#[path = "strategy_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "strategy_smoke_tests.rs"]
mod smoke_tests;
