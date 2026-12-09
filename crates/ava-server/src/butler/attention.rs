//! `attention` — 注意力预算与 kill switch（设计 §5.5 / D8）。
//!
//! 服务端第一类裁决机制，持久化于当前用户分区的
//! `users/<uid>/butler/attention.json`（分区由调用方显式传入 `UserPartition`，
//! 未登录回退机器级 `<AVA_HOME>/butler/attention.json`；tmp+rename 原子写）。
//! 旧机器级文件在分区模式下首次读取时幂等搬迁进分区（见 `migrate_legacy`）。
//! 裁决对齐 §5.5 伪码：
//!
//! - **L4 必达**：直通广播 + escalations 队列（在 `send_message_to_user` 实现，
//!   不经本模块）；
//! - **L1 静默**：仅写素材池（晨报汇总，M2-③ heartbeat 消费）；
//! - **L2/L3**：静默时段（quiet hours）降级进素材池（**降级不丢弃**）；其余
//!   按聚合窗口（`notification.rs`）直发。**不设日打扰配额**——管家自主汇报
//!   的价值高于条数节流，重复噪音由话题级去重（提案指纹、心跳去抖）承担；
//! - **kill switch**：紧急停止——但ler 自主信件（结算回灌 / 审批代理 /
//!   心跳）全部静默，digest 仍回写台账；用户直接在 worker 会话操作不受影响。
//!
//! 成本预算与提案指纹按「自然日」滚动（本地时区）。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::Local;
use serde::{Deserialize, Serialize};

use super::BUTLER_DIR;

/// 注意力状态文件名（`<AVA_HOME>/butler/attention.json`）。
pub(crate) const ATTENTION_FILE: &str = "attention.json";

/// 成本预算缺省档（安全档）：单日派发 20 次 / 软 200 分 / 硬 500 分 /
/// 软 120 分钟 / 硬 240 分钟。`0` 一律表示「该维度不限」。
pub(crate) const DEFAULT_MAX_DISPATCHES_PER_DAY: u32 = 20;
pub(crate) const DEFAULT_SOFT_COST_CENTS: u64 = 200;
pub(crate) const DEFAULT_HARD_COST_CENTS: u64 = 500;
pub(crate) const DEFAULT_SOFT_MINUTES: u32 = 120;
pub(crate) const DEFAULT_HARD_MINUTES: u32 = 240;

/// 成本预算配置（管家主动派发的配额；落盘于 `attention.json` 的 `budget`）。
///
/// 金额一律用**整数分**：`AttentionState` 派生 `Eq`，f64 会破坏它，且浮点累加
/// 会漂移（入口处 `(cost_usd * 100.0).round()` 换算一次）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BudgetConfig {
    /// 单日派发上限（`0` = 不限）。
    pub max_dispatches_per_day: u32,
    /// 软成本阈值（worker 侧累计，分）。
    pub soft_cost_cents: u64,
    /// 硬成本阈值（分）。
    pub hard_cost_cents: u64,
    /// 软时长阈值（worker 累计运行分钟）。
    pub soft_minutes: u32,
    /// 硬时长阈值（分钟）。
    pub hard_minutes: u32,
}

impl Default for BudgetConfig {
    fn default() -> Self {
        Self {
            max_dispatches_per_day: DEFAULT_MAX_DISPATCHES_PER_DAY,
            soft_cost_cents: DEFAULT_SOFT_COST_CENTS,
            hard_cost_cents: DEFAULT_HARD_COST_CENTS,
            soft_minutes: DEFAULT_SOFT_MINUTES,
            hard_minutes: DEFAULT_HARD_MINUTES,
        }
    }
}

/// 预算越线档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetLevel {
    /// 软阈值：向用户说明现状并请示，不硬停。
    Soft,
    /// 硬阈值：暂停新的派发并 L4 请示。
    Hard,
}

/// 记账归属桶（A3-2 §2.2②：管家自身 vs 派出的会话）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpendBucket {
    /// 管家自身回合（心跳巡检 / 立项推进 / 对话）——「感知自己的消耗」必需。
    Own,
    /// 管家派出的会话回合（预算主判据；含非台账的杂项会话）。
    Worker,
}

/// 当日消耗（自然日滚动，与 `spend.date` 同 `rollover` 语义）。
///
/// 双桶记账：`worker_*` 是管家派出的会话侧消耗（预算主判据），`own_*` 是
/// 管家自身回合（心跳巡检 / 立项推进 / 对话）——「感知自己的消耗」必需，
/// 且不参与派发闸门判定。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SpendState {
    /// 消耗计数所属自然日（`YYYY-MM-DD` 本地时区）。
    pub date: String,
    /// 当日派发数（管家主动派的 worker 数）。
    pub dispatches: u32,
    /// worker 侧 token 累计。
    pub worker_tokens: u64,
    /// worker 侧成本累计（分）。
    pub worker_cost_cents: u64,
    /// worker 侧累计运行分钟。
    pub worker_minutes: u64,
    /// worker 侧工具调用累计。
    pub worker_tool_calls: u64,
    /// 管家自身 token 累计。
    pub own_tokens: u64,
    /// 管家自身成本累计（分）。
    pub own_cost_cents: u64,
    /// 当日软阈值已通报（防每轮心跳重复通报）。
    pub soft_notified: bool,
    /// 当日硬阈值已通报。
    pub hard_notified: bool,
}

impl SpendState {
    /// 越线判定（硬优先）：成本 / 时长 / 派发数三维取最严；`0` 维度跳过。
    pub fn exceeded(&self, budget: &BudgetConfig) -> Option<BudgetLevel> {
        let hard = (budget.hard_cost_cents > 0 && self.worker_cost_cents >= budget.hard_cost_cents)
            || (budget.hard_minutes > 0 && self.worker_minutes >= u64::from(budget.hard_minutes))
            || (budget.max_dispatches_per_day > 0
                && self.dispatches >= budget.max_dispatches_per_day);
        if hard {
            return Some(BudgetLevel::Hard);
        }
        let soft = (budget.soft_cost_cents > 0 && self.worker_cost_cents >= budget.soft_cost_cents)
            || (budget.soft_minutes > 0 && self.worker_minutes >= u64::from(budget.soft_minutes));
        if soft {
            return Some(BudgetLevel::Soft);
        }
        None
    }
}

/// 一次性授权（A3-3 §4.5，缺省关闭）：开启后模型可对清单内类别的机会提案
/// 直接执行而无需先请示；清单外仍 propose-then-act。
///
/// v1 只有**提示词语义**，无机械强制（缺类别识别的确定性判据）；风险由
/// 「缺省 `None` = 关闭 + 仅本机设置页可改」承担，机械强制留待 accept/reject
/// 数据积累后评估。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoProposal {
    /// 是否开启一次性授权。
    #[serde(default)]
    pub enabled: bool,
    /// 允许直接执行的提案类别（自由文本，如 `依赖升级` / `测试补全`）。
    #[serde(default)]
    pub categories: Vec<String>,
}

/// 静默时段（`HH:MM`，允许跨午夜：`start > end` 表示跨天区间）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuietHours {
    pub start: String,
    pub end: String,
}

impl QuietHours {
    /// `HH:MM` 时间点是否落在区间内（含边界；跨午夜区间按 wrap 判定）。
    pub fn contains(&self, hhmm: &str) -> bool {
        let (Some(start), Some(end)) = (parse_hhmm(&self.start), parse_hhmm(&self.end)) else {
            return false;
        };
        let Some(now) = parse_hhmm(hhmm) else {
            return false;
        };
        if start <= end {
            now >= start && now <= end
        } else {
            now >= start || now <= end
        }
    }
}

/// 裁决结果（§5.5 伪码输出）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// 直发（经 `notification::Notifier` 聚合窗口）。
    Deliver,
    /// 降级进素材池（`reason` 标注降级原因，晨报可见）。
    Pool(&'static str),
}

/// 注意力预算状态（持久化）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AttentionState {
    /// 静默时段（`None` = 不静默）。
    pub quiet_hours: Option<QuietHours>,
    /// 紧急停止：但ler 自主信件/心跳/审批代理全部静默。
    pub kill_switch: bool,
    /// L1/降级素材池（晨报素材，heartbeat 晨报后清空）。
    pub morning_pool: Vec<String>,
    /// 成本预算配置（A3-2）。
    pub budget: BudgetConfig,
    /// 当日消耗（A3-2，随 `rollover` 重置）。
    pub spend: SpendState,
    /// 机会提案去重指纹（`指纹 → YYYY-MM-DD`；A3-3 §4.2，`rollover` 清理非当日）。
    pub proposal_marks: BTreeMap<String, String>,
    /// 一次性授权（A3-3 §4.5，`None` = 关闭）。
    pub auto_proposal: Option<AutoProposal>,
    /// 工作空间切换豁免标记：用户切换工作空间后置位，随后首条 L2/L3 主动汇报
    /// 免静默时段压制并清除标记（切换是用户主动行为，此刻用户就在界面前，汇报
    /// 若被压进素材池，用户切换后看不到任何回应）。
    pub switch_notice_pending: bool,
}

impl AttentionState {
    /// 当前时刻是否处于静默时段（本地时区）。
    pub fn is_quiet_now(&self) -> bool {
        self.quiet_hours
            .as_ref()
            .is_some_and(|q| q.contains(&Local::now().format("%H:%M").to_string()))
    }

    /// 日滚动：跨自然日重置当日消耗，并清理过期提案指纹（幂等）。
    pub fn rollover(&mut self, today: &str) {
        if self.spend.date != today {
            self.spend = SpendState {
                date: today.to_string(),
                ..SpendState::default()
            };
        }
        // 同一信号次日允许再提案（口径：当日去重，不做多日抑制）。
        self.proposal_marks.retain(|_, date| date == today);
    }

    /// 该指纹今日是否已提案过（A3-3 §4.2：同一指纹当日只提案一次）。
    pub fn proposal_seen(&self, fingerprint: &str, today: &str) -> bool {
        self.proposal_marks
            .get(fingerprint)
            .is_some_and(|date| date == today)
    }

    /// 裁决（§5.5 伪码，仅 L1/L2/L3 进入；L4 必达直通不经此处）。
    /// L1 一律进素材池；L2/L3 静默时段降级进素材池（不丢弃），其余直发。
    /// 不设日打扰配额：条数节流由调用方的聚合窗口与话题级去重承担。
    pub fn adjudicate(&mut self, level: &str, hhmm: &str) -> Verdict {
        if level == "L1" {
            return Verdict::Pool("L1 静默素材");
        }
        // 工作空间切换豁免（一次事件只豁免一条）：用户刚切换工作空间，此刻就在
        // 界面前操作，随即的汇报不该被静默时段压制。
        if self.switch_notice_pending {
            self.switch_notice_pending = false;
            return Verdict::Deliver;
        }
        if self.quiet_hours.as_ref().is_some_and(|q| q.contains(hhmm)) {
            return Verdict::Pool("静默时段降级");
        }
        Verdict::Deliver
    }

    /// 追加素材池条目（池有界：保留最近 50 条，防长跑膨胀）。
    pub fn push_pool(&mut self, entry: String) {
        self.morning_pool.push(entry);
        if self.morning_pool.len() > 50 {
            let drop = self.morning_pool.len() - 50;
            self.morning_pool.drain(0..drop);
        }
    }
}

/// 注意力状态存储：load / mutate（读改写事务，tmp+rename 原子写）。
pub struct AttentionStore {
    path: PathBuf,
    /// 机器级旧路径：分区模式下（登录态）首次 load 时幂等搬迁来源。
    /// 未登录时与 `path` 同位，为 `None`。
    legacy_path: Option<PathBuf>,
}

impl AttentionStore {
    /// 显式分区构造：状态落 `<partition>/butler/attention.json`（登录态即
    /// `users/<uid>/butler/`，未登录回退机器级 `butler/`）；机器级旧路径仅作
    /// 一次性搬迁来源。
    pub fn new_in(partition: &ava_harness::transcript::UserPartition) -> Self {
        let path = partition.root().join(BUTLER_DIR).join(ATTENTION_FILE);
        let machine = partition.data_dir().join(BUTLER_DIR).join(ATTENTION_FILE);
        Self {
            legacy_path: (machine != path).then_some(machine),
            path,
        }
    }

    /// 读取状态：文件缺失 / 损坏回退缺省（fail-open 到不打扰的缺省档）。
    pub fn load(&self) -> AttentionState {
        // 一次性搬迁：分区文件缺失且旧机器级文件存在时先搬迁再读。
        if let Some(legacy) = &self.legacy_path {
            if !self.path.exists() && legacy.exists() {
                self.migrate_legacy(legacy);
            }
        }
        let Ok(raw) = fs::read_to_string(&self.path) else {
            return AttentionState::default();
        };
        match serde_json::from_str::<AttentionState>(&raw) {
            Ok(state) => state,
            Err(e) => {
                tracing::warn!(
                    path = %self.path.display(),
                    error = %e,
                    "attention.json 解析失败，回退缺省注意力档"
                );
                AttentionState::default()
            }
        }
    }

    /// 旧机器级 `attention.json` 幂等搬迁进用户分区（tmp+rename 原子复制）。
    ///
    /// 解析失败不搬迁（避免把损坏文件带进分区）；复制而非 rename——旧文件可能
    /// 被运行中心跳的写句柄占用（Windows rename 会 EBUSY），残留旧文件无害，
    /// 分区文件落定后读取不再回落。搬迁失败仅告警，`load` 回退缺省档。
    fn migrate_legacy(&self, legacy: &Path) {
        let state = fs::read_to_string(legacy)
            .ok()
            .and_then(|raw| serde_json::from_str::<AttentionState>(&raw).ok());
        let Some(state) = state else {
            tracing::warn!(
                from = %legacy.display(),
                "旧机器级 attention.json 读取/解析失败，跳过搬迁（首次读取回退缺省档）"
            );
            return;
        };
        let json = match serde_json::to_string_pretty(&state) {
            Ok(json) => json,
            Err(_) => return,
        };
        if let Some(parent) = self.path.parent() {
            if fs::create_dir_all(parent).is_err() {
                return;
            }
        }
        let tmp = self.path.with_extension("json.tmp");
        if fs::write(&tmp, json)
            .and_then(|()| fs::rename(&tmp, &self.path))
            .is_ok()
        {
            tracing::info!(
                from = %legacy.display(),
                to = %self.path.display(),
                "旧机器级 attention.json 已搬迁进用户分区"
            );
        } else {
            tracing::warn!(
                from = %legacy.display(),
                "旧机器级 attention.json 搬迁失败，本次读取回退缺省档"
            );
        }
    }

    /// 派发数闸门（A3-2「硬预算 → 暂停并升级」的确定性落点）：占用一次当日
    /// 派发额度（`max_dispatches_per_day == 0` 表示该维度不限）。
    ///
    /// 返回 `Err(说明)` 仅表示**额度已用尽**（调用方应拒绝本次派发）；落盘失败
    /// 采取 fail-open（留痕放行），不让存储故障冻结派发能力。
    pub fn consume_dispatch(&self, today: &str) -> Result<(), String> {
        let mut denial = None;
        let outcome = self.mutate(|s| {
            s.rollover(today);
            let max = s.budget.max_dispatches_per_day;
            if max > 0 && s.spend.dispatches >= max {
                denial = Some(format!(
                    "今日派发已达预算上限（{}/{max}），暂停新的派发；\
                     请用 send_message_to_user(L4) 向用户请示提升预算或等待次日重置",
                    s.spend.dispatches
                ));
                return Ok(());
            }
            s.spend.dispatches += 1;
            Ok(())
        });
        if let Err(e) = outcome {
            tracing::warn!(error = %e, "派发预算记账失败，本次派发放行（fail-open）");
            return Ok(());
        }
        match denial {
            Some(reason) => Err(reason),
            None => Ok(()),
        }
    }

    /// 回合记账（A3-2 §2.2②）：按归属桶累加 token 与成本（分）。
    ///
    /// 必须在结算 tap 的门禁**之前**调用——管家自身回合（心跳 / 立项 / 对话）
    /// 若在门禁之后记账会被静默丢弃，预算就会「越用越不准」。
    pub fn record_spend(
        &self,
        today: &str,
        bucket: SpendBucket,
        tokens: u64,
        cost_cents: u64,
    ) -> Result<(), String> {
        self.mutate(|s| {
            s.rollover(today);
            match bucket {
                SpendBucket::Own => {
                    s.spend.own_tokens += tokens;
                    s.spend.own_cost_cents += cost_cents;
                }
                SpendBucket::Worker => {
                    s.spend.worker_tokens += tokens;
                    s.spend.worker_cost_cents += cost_cents;
                }
            }
            Ok(())
        })?;
        Ok(())
    }

    /// worker 会话收尾记账（A3-2 §2.2③）：累加运行分钟与工具调用数。
    pub fn record_worker_session(
        &self,
        today: &str,
        minutes: u64,
        tool_calls: u64,
    ) -> Result<(), String> {
        self.mutate(|s| {
            s.rollover(today);
            s.spend.worker_minutes += minutes;
            s.spend.worker_tool_calls += tool_calls;
            Ok(())
        })?;
        Ok(())
    }

    /// 读改写事务：闭包改内存态后原子落盘。落盘失败返回 Err（内存态不外泄）。
    ///
    /// 进程内按路径加锁：`load → 闭包 → write` 是无锁 RMW，多个 worker 同时
    /// 结算会丢更新（tmp+rename 只保证文件可见性，不防并发覆盖）。锁粒度是
    /// `attention.json` 路径，闭包内**禁止**再次调用 `mutate`（不可重入）。
    pub fn mutate(
        &self,
        f: impl FnOnce(&mut AttentionState) -> Result<(), String>,
    ) -> Result<AttentionState, String> {
        let lock = path_lock(&self.path);
        let _guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut state = self.load();
        f(&mut state)?;
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let tmp = self.path.with_extension("json.tmp");
        fs::write(
            &tmp,
            serde_json::to_string_pretty(&state).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        fs::rename(&tmp, &self.path).map_err(|e| e.to_string())?;
        Ok(state)
    }
}

/// 按 `attention.json` 路径共享的进程内互斥量（`AttentionStore::mutate` 用）。
///
/// 同一路径只持同一把锁；跨进程不生效（单边车部署已足够，多实例共享同一
/// `AVA_HOME` 本就被 transcript 单写假设排除）。
fn path_lock(path: &Path) -> std::sync::Arc<std::sync::Mutex<()>> {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let locks = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = locks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(guard.entry(path.to_path_buf()).or_default())
}

/// 解析 `HH:MM` 为分钟数（非法输入返回 `None`）。
fn parse_hhmm(s: &str) -> Option<u32> {
    let (h, m) = s.split_once(':')?;
    let h: u32 = h.trim().parse().ok()?;
    let m: u32 = m.trim().parse().ok()?;
    if h > 23 || m > 59 {
        return None;
    }
    Some(h * 60 + m)
}

/// 本地自然日（`YYYY-MM-DD`）。
pub(crate) fn today_str() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}

#[cfg(test)]
#[path = "attention_tests.rs"]
mod tests;
