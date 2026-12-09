//! `heartbeat` — 心跳巡检与晨报（设计 §5.4 / FR-6）。
//!
//! 两个独立 tokio 循环（fire-and-forget，不建重试/去重队列）：
//!
//! - **心跳巡检**（默认 30min interval）：组装台账简报（非终态 worker 盘点 +
//!   未决 escalations 数 + 最近结算摘要）投递但ler；静默时段与 kill switch
//!   跳过。刻意不注册进 tasks 调度器（不污染用户任务列表，`<AVA_HOME>` 下
//!   无新增任务实体）。
//! - **晨报**（presence watch，60s 粒度）：观察全局事件通道订阅者数——
//!   前端离线超过 30min 后恢复连接时，投递晨报（离线时长 + 素材池 flush +
//!   台账盘点 + 待升级项）；同一离线周期只报一次（去重）。
//!
//! 两循环均不触碰 run 编排之外的状态：信件经 `send_delegated` 走既有
//! `RunSource::Delegated` 审计链路。

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::broadcast;

use crate::seat::SeatOwner;
use crate::sessions::SessionService;

use super::attention::{AttentionState, AttentionStore, BudgetLevel};
use super::roster::{EscalationEntry, RosterFile, RosterStore, RosterWorker, WorkerStatus};

/// 心跳巡检间隔（§5.4：默认 30min）。
pub(crate) const HEARTBEAT_INTERVAL_SECS: u64 = 30 * 60;

/// presence 轮询粒度（60s）。
pub(crate) const PRESENCE_POLL_SECS: u64 = 60;

/// 晨报触发的离线时长下限（30min）。
pub(crate) const MORNING_REPORT_OFFLINE_SECS: u64 = 30 * 60;

/// 晨报简报中单条素材的最大长度（字符）。
const POOL_ENTRY_MAX_CHARS: usize = 120;

/// 装配并启动心跳 + presence 两个后台循环（main 装配期调用一次）。
pub fn spawn(
    svc: Arc<SessionService>,
    butler_session_id: String,
    event_sender: broadcast::Sender<Value>,
    seat: Arc<SeatOwner>,
) {
    tokio::spawn(heartbeat_loop(
        Arc::clone(&svc),
        butler_session_id.clone(),
        Arc::clone(&seat),
    ));
    tokio::spawn(presence_loop(svc, butler_session_id, seat, event_sender));
}

/// 心跳巡检循环：interval tick → 门禁（kill switch / 静默时段）→ 投递简报。
async fn heartbeat_loop(svc: Arc<SessionService>, butler_session_id: String, seat: Arc<SeatOwner>) {
    let partition = seat.partition();
    // interval 首个 tick 立即返回：跳过，首个巡检从 30min 后开始。
    let mut interval = tokio::time::interval(Duration::from_secs(HEARTBEAT_INTERVAL_SECS));
    interval.tick().await;
    loop {
        interval.tick().await;
        if !seat.is_active() {
            tracing::info!("座位已失效，心跳巡检退出");
            return;
        }
        let attention = AttentionStore::new_in(partition).load();
        if attention.kill_switch {
            continue;
        }
        // 静默时段不投递（§5.4 HeartbeatSource；fire-and-forget，不补投）。
        if attention.is_quiet_now() {
            tracing::debug!("静默时段，心跳巡检跳过");
            continue;
        }
        // 预算越线通报（A3-2 §2.3）：刻意放在「台账无活动」门禁**之前**——花费
        // 恰恰发生在 worker 全部终态之后，被静默门禁吞掉就永远通报不出去。
        // 软/硬阈值当日各通报一次；投递成功才算通报过（失败下轮重试）。
        if let Some((level, brief)) = budget_notice(&attention) {
            match super::letter::deliver(&svc, &butler_session_id, brief).await {
                Ok(()) => {
                    tracing::info!(butler = %butler_session_id, ?level, "预算越线信件已投递但ler");
                    mark_budget_notified(partition, level);
                }
                Err(err) => {
                    tracing::warn!(butler = %butler_session_id, error = %err, "预算越线信件投递失败");
                }
            }
            continue;
        }
        let roster = match RosterStore::new_in(partition).load() {
            Ok(roster) => roster,
            Err(err) => {
                tracing::warn!(error = %err, "心跳巡检读取台账失败");
                continue;
            }
        };
        // 源头减噪（设计 §5.4 注意力预算）：台账无活动事项（无非终态 worker、
        // 无未决升级、无可提案信号）时直接静默跳过——无事可巡检，投递简报只会
        // 诱发管家向用户发送例行汇报，污染对话流。
        let now = now_ms();
        if !has_pending_activity(&roster, now) {
            tracing::debug!("台账无活动事项，心跳巡检静默跳过");
            continue;
        }
        // 优先让路（§5.4 注意力预算）：butler 会话 run 占线时本轮静默跳过——
        // agent loop 串行，例行巡检不得抢占用户消息的响应窗口（fire-and-forget，
        // 下轮心跳再巡）。
        let (running, _) = svc.running_sessions().await;
        if running.iter().any(|id| id == &butler_session_id) {
            tracing::debug!("butler 会话运行中，心跳巡检本轮让路");
            continue;
        }
        let today = crate::butler::attention::today_str();
        // 机会提案候选（A3-3 §4.1/§4.2）：单次最多 1 条 + 指纹当日去重。
        let proposal = proposal_candidate(&roster, partition, &attention, &today, now);
        let (brief, nudged) = {
            let dream = dream_ledger_summary(svc.default_workspace_root());
            build_inspection(
                &roster,
                dream.as_deref(),
                proposal.as_ref().map(|p| p.text.as_str()),
            )
        };
        match super::letter::deliver(&svc, &butler_session_id, brief).await {
            Ok(()) => {
                tracing::info!(butler = %butler_session_id, "心跳巡检简报已投递但ler");
                // 催办留痕：仅投递成功才递增（失败下轮心跳重新纳入简报重催）。
                nudge_escalations(partition, &nudged);
                // 提案指纹留痕（失败则下轮重新提案）。
                if let Some(proposal) = &proposal {
                    mark_proposal(partition, &proposal.fingerprint, &today);
                }
            }
            Err(err) => {
                tracing::warn!(butler = %butler_session_id, error = %err, "心跳巡检简报投递失败");
            }
        }
    }
}

/// presence 循环：观察全局事件通道订阅者（前端连接）——离线超阈值后恢复时
/// 投递晨报；同一离线周期只报一次。
async fn presence_loop(
    svc: Arc<SessionService>,
    butler_session_id: String,
    seat: Arc<SeatOwner>,
    event_sender: broadcast::Sender<Value>,
) {
    let mut offline_since: Option<Instant> = None;
    let mut reported_this_cycle = false;
    let mut tick = tokio::time::interval(Duration::from_secs(PRESENCE_POLL_SECS));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        if !seat.is_active() {
            tracing::info!("座位已失效，presence 巡检退出");
            return;
        }
        let online = event_sender.receiver_count() > 0;
        if online {
            if let Some(since) = offline_since.take() {
                let offline_secs = since.elapsed().as_secs();
                if !reported_this_cycle && offline_secs >= MORNING_REPORT_OFFLINE_SECS {
                    reported_this_cycle = true;
                    deliver_morning_report(
                        &svc,
                        &butler_session_id,
                        seat.partition(),
                        offline_secs,
                    )
                    .await;
                }
            }
        } else if offline_since.is_none() {
            // 离线开始：新周期重置去重标记。
            offline_since = Some(Instant::now());
            reported_this_cycle = false;
        }
    }
}

/// 预算越线信件（A3-2 §2.3）：软/硬阈值当日各通报一次，返回待投递信件。
///
/// 硬优先（`SpendState::exceeded` 已取最严维度）；kill switch 与静默时段的
/// 抑制在调用方门禁完成（预算照记，只是不送达）。
fn budget_notice(attention: &AttentionState) -> Option<(BudgetLevel, String)> {
    let level = attention.spend.exceeded(&attention.budget)?;
    let notified = match level {
        BudgetLevel::Soft => attention.spend.soft_notified,
        BudgetLevel::Hard => attention.spend.hard_notified,
    };
    (!notified).then(|| (level, build_budget_notice(attention, level)))
}

/// 预算信件正文：双桶消耗（worker / 管家自身）+ 三档阈值 + 处置指引。
fn build_budget_notice(attention: &AttentionState, level: BudgetLevel) -> String {
    let spend = &attention.spend;
    let budget = &attention.budget;
    format!(
        "{head}\nworker 侧：派发 {dispatches} 次 / {wt} tokens / {wm} 分钟 / {wc} 次工具调用；\
         管家自身：{ot} tokens / {oc} 分。\n阈值：软 {soft_cost} 分 / {soft_min} 分钟；\
         硬 {hard_cost} 分 / {hard_min} 分钟；日派发上限 {max_dispatch} 次（0=不限）。\n{tail}",
        head = match level {
            BudgetLevel::Soft => "[预算阈值] 今日消耗已触及软阈值（未硬停）。",
            BudgetLevel::Hard => "[预算超限] 今日已触达硬阈值，新的派发已被自动暂停。",
        },
        dispatches = spend.dispatches,
        wt = spend.worker_tokens,
        wm = spend.worker_minutes,
        wc = spend.worker_tool_calls,
        ot = spend.own_tokens,
        oc = spend.own_cost_cents,
        soft_cost = budget.soft_cost_cents,
        soft_min = budget.soft_minutes,
        hard_cost = budget.hard_cost_cents,
        hard_min = budget.hard_minutes,
        max_dispatch = budget.max_dispatches_per_day,
        tail = match level {
            BudgetLevel::Soft =>
                "请向用户说明现状并请示是否继续（send_message_to_user）；\
                                 未获授权前不要扩大派发规模。",
            BudgetLevel::Hard =>
                "请立即用 send_message_to_user(L4) 向用户请示提升预算\
                                  （或等待次日自动重置），并暂停新的派发。",
        }
    )
}

/// 通报留痕（仅在信件投递成功后调用，失败下轮心跳重试）。
fn mark_budget_notified(partition: &ava_harness::transcript::UserPartition, level: BudgetLevel) {
    let result = AttentionStore::new_in(partition).mutate(|s| {
        match level {
            BudgetLevel::Soft => s.spend.soft_notified = true,
            BudgetLevel::Hard => s.spend.hard_notified = true,
        }
        Ok(())
    });
    if let Err(err) = result {
        tracing::warn!(error = %err, "预算通报标记落盘失败（下轮心跳会重复通报）");
    }
}

/// 组装并投递晨报：素材池 drain（读改写事务）+ 台账盘点 + 待升级项。
async fn deliver_morning_report(
    svc: &Arc<SessionService>,
    butler_session_id: &str,
    partition: &ava_harness::transcript::UserPartition,
    offline_secs: u64,
) {
    if AttentionStore::new_in(partition).load().kill_switch {
        return;
    }
    // 素材池 drain：读出后清空（清空失败则本轮不取素材，池留待下次晨报，
    // 避免投递失败造成重复）。
    let store = AttentionStore::new_in(partition);
    let current_pool = store.load().morning_pool;
    let pool = match store.mutate(|s| {
        s.morning_pool.clear();
        Ok(())
    }) {
        Ok(_) => current_pool,
        Err(err) => {
            tracing::warn!(error = %err, "晨报素材池清空失败，本轮不取素材");
            Vec::new()
        }
    };
    let roster = match RosterStore::new_in(partition).load() {
        Ok(roster) => roster,
        Err(err) => {
            tracing::warn!(error = %err, "晨报读取台账失败");
            return;
        }
    };
    let brief = build_morning_report(&roster, offline_secs, &pool);
    match super::letter::deliver(svc, butler_session_id, brief).await {
        Ok(()) => {
            tracing::info!(butler = %butler_session_id, "晨报已投递但ler");
        }
        Err(err) => {
            // 投递失败：素材已 drain，丢失仅影响本次晨报丰富度（可接受）。
            tracing::warn!(butler = %butler_session_id, error = %err, "晨报投递失败");
        }
    }
}

/// dream 产物台账约定路径（前瞻挂点，设计 §9 M3）：dream 模式尚未实现，先
/// 约定 `<默认工作空间>/.ava/dream/ledger.md`；心跳只读扫描，存在则摘要进
/// 简报（为空/不存在静默），butler 端不写该目录。
const DREAM_LEDGER_REL: &str = ".ava/dream/ledger.md";
/// dream 台账摘要截断（字符）。
const DREAM_LEDGER_MAX_CHARS: usize = 300;

/// 只读扫描 dream 产物台账；存在非空内容则返回摘要段，否则 `None`（静默）。
fn dream_ledger_summary(workspace_root: &std::path::Path) -> Option<String> {
    let content = std::fs::read_to_string(workspace_root.join(DREAM_LEDGER_REL)).ok()?;
    let text: String = content
        .trim()
        .chars()
        .take(DREAM_LEDGER_MAX_CHARS)
        .collect();
    (!text.is_empty()).then(|| {
        format!("[dream 产物] 工作空间存在 dream 台账（{DREAM_LEDGER_REL}），摘要：{text}")
    })
}

/// 台账是否存在值得巡检的活动事项（非终态 worker / 未决升级 / 可提案信号）；
/// 空台账心跳不投递（`heartbeat_loop` 门禁，测试消费）。
///
/// A3-3 扩展：全终态的台账也可能是提案来源（反复失败信号），若仍按「无活动即
/// 静默」跳过，提案永远产生不了——这是提案链路的**关键接线点**。
fn has_pending_activity(roster: &RosterFile, now_ms: u64) -> bool {
    roster.workers.iter().any(|w| !w.status.is_terminal())
        || roster.escalations.iter().any(|e| !e.resolved)
        || !failure_candidates(roster, now_ms).is_empty()
}

/// 召开提案的信号窗口与阈值（A3-3 §4.1）。
const PROPOSAL_FAILURE_WINDOW_MS: u64 = 24 * 60 * 60 * 1000;
/// 停机判定：非终态 worker 已运行超过该时长 **且** transcript 长时间无更新。
const PROPOSAL_STALL_MINUTES: u64 = 120;
const PROPOSAL_STALL_IDLE_MINUTES: u64 = 30;
/// 升级积压门槛（条）与最早一条的滞留时长。
const PROPOSAL_BACKLOG_MIN: usize = 3;
const PROPOSAL_BACKLOG_HOURS: u64 = 24;

/// 一条机会提案候选（信号事实 + 去重指纹）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Proposal {
    /// 去重指纹：`信号:工作空间或会话`（当日去重，跨信号互不覆盖）。
    fingerprint: String,
    /// 简报段落正文（只陈述台账事实与方向建议，收益/成本由模型评估）。
    text: String,
}

/// 解析 epoch 毫秒串（台账时间戳统一口径）；非法返回 `None`。
fn parse_ms(raw: &str) -> Option<u64> {
    raw.trim().parse().ok()
}

/// 当前 epoch 毫秒（与台账 `created_at` 同口径）。
fn now_ms() -> u64 {
    crate::utils::now_str().parse().unwrap_or(0)
}

/// 反复失败信号：同工作空间近 24h 内有 ≥2 个终态且失败过（`fail_count ≥1`）的
/// worker —— 说明可能是策略性问题，而非单个任务偶发。
fn failure_candidates(roster: &RosterFile, now_ms: u64) -> Vec<Proposal> {
    let mut by_workspace: std::collections::BTreeMap<&str, Vec<&RosterWorker>> =
        std::collections::BTreeMap::new();
    for worker in &roster.workers {
        let Some(created) = parse_ms(&worker.created_at) else {
            continue;
        };
        let recent = now_ms.saturating_sub(created) <= PROPOSAL_FAILURE_WINDOW_MS;
        if worker.status.is_terminal() && worker.fail_count >= 1 && recent {
            by_workspace
                .entry(worker.workspace.as_str())
                .or_default()
                .push(worker);
        }
    }
    by_workspace
        .into_iter()
        .filter(|(_, workers)| workers.len() >= 2)
        .map(|(workspace, workers)| Proposal {
            fingerprint: format!("repeated_failure:{workspace}"),
            text: format!(
                "工作空间 {workspace} 近 24h 有 {} 个 worker 连续失败（{}）——\
                 建议换派发策略/换专家/补前置条件，而不是原样重派。",
                workers.len(),
                workers
                    .iter()
                    .map(|w| format!("{}（失败 {} 次）", w.title, w.fail_count))
                    .collect::<Vec<_>>()
                    .join("、")
            ),
        })
        .collect()
}

/// 长期停滞信号：非终态 worker 已运行超 2h，且 transcript 超 30min 无新写入。
fn stall_candidates(
    roster: &RosterFile,
    partition: &ava_harness::transcript::UserPartition,
    now_ms: u64,
) -> Vec<Proposal> {
    roster
        .workers
        .iter()
        .filter(|w| !w.status.is_terminal())
        .filter_map(|worker| {
            let created = parse_ms(&worker.created_at)?;
            let running_minutes = now_ms.saturating_sub(created) / 60_000;
            if running_minutes < PROPOSAL_STALL_MINUTES {
                return None;
            }
            let idle_minutes = transcript_idle_minutes(partition, &worker.session_id)?;
            (idle_minutes >= PROPOSAL_STALL_IDLE_MINUTES).then(|| Proposal {
                fingerprint: format!("stalled:{}", worker.session_id),
                text: format!(
                    "worker「{}」（session {}）已运行 {} 分钟且 {idle_minutes} 分钟无新输出——\
                     建议 cancel_worker 后重新拆解，或先向用户请示。",
                    worker.title, worker.session_id, running_minutes
                ),
            })
        })
        .collect()
}

/// transcript 距上次写入的分钟数（文件缺失/不可读返回 `None`，不当作停滞）。
fn transcript_idle_minutes(
    partition: &ava_harness::transcript::UserPartition,
    session_id: &str,
) -> Option<u64> {
    let path = crate::utils::find_session_path(partition, session_id)?;
    let modified = std::fs::metadata(&path).ok()?.modified().ok()?;
    let mtime_ms = modified
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis() as u64;
    Some(now_ms().saturating_sub(mtime_ms) / 60_000)
}

/// 升级积压信号：未决升级 ≥3 条且最早一条已滞留 >24h。
fn backlog_candidates(roster: &RosterFile, now_ms: u64) -> Vec<Proposal> {
    let pending: Vec<&EscalationEntry> =
        roster.escalations.iter().filter(|e| !e.resolved).collect();
    if pending.len() < PROPOSAL_BACKLOG_MIN {
        return Vec::new();
    }
    let Some(oldest) = pending.iter().filter_map(|e| parse_ms(&e.created_at)).min() else {
        return Vec::new();
    };
    let hours = now_ms.saturating_sub(oldest) / 3_600_000;
    if hours < PROPOSAL_BACKLOG_HOURS {
        return Vec::new();
    }
    vec![Proposal {
        fingerprint: "escalation_backlog:global".to_string(),
        text: format!(
            "待用户裁决事项积压 {} 项（最早已滞留 {hours} 小时）——\
             建议合并为一条汇报请用户批量裁决，而不是逐条再催。",
            pending.len()
        ),
    }]
}

/// 选一条今日未提案过（按去重指纹）的候选：单次心跳最多 1 条（注意力经济：
/// 提案本身也是打扰）。检测顺序 = 失败 → 停滞 → 积压。
fn proposal_candidate(
    roster: &RosterFile,
    partition: &ava_harness::transcript::UserPartition,
    attention: &AttentionState,
    today: &str,
    now_ms: u64,
) -> Option<Proposal> {
    failure_candidates(roster, now_ms)
        .into_iter()
        .chain(stall_candidates(roster, partition, now_ms))
        .chain(backlog_candidates(roster, now_ms))
        .find(|p| !attention.proposal_seen(&p.fingerprint, today))
}

/// 提案指纹留痕（仅在简报投递成功后调用；失败下轮心跳会重新纳入）。
fn mark_proposal(
    partition: &ava_harness::transcript::UserPartition,
    fingerprint: &str,
    today: &str,
) {
    let result = AttentionStore::new_in(partition).mutate(|s| {
        s.rollover(today);
        s.proposal_marks
            .insert(fingerprint.to_string(), today.to_string());
        Ok(())
    });
    if let Err(err) = result {
        tracing::warn!(fingerprint, error = %err, "提案指纹落盘失败（下轮可能重复提案）");
    }
}

/// 升级条目催办上限：并入心跳简报 3 次后不再逐条列出（仅计入未决总数，转为
/// 晨报与用户查阅）——避免对用户长期未处理事项无限催办制造噪声。
const ESCALATION_NUDGE_MAX: u32 = 3;

/// 心跳巡检简报：未决升级催办（段首，最多列 3 条并标注第 k 次提醒）+ 非终态
/// worker 盘点 + 最近结算摘要 + 机会提案候选（A3-3，无则省略）+ dream 台账摘要
/// （前瞻挂点，无则省略）。
///
/// 返回 `(简报, 本次纳入催办的升级 id 列表)`：投递成功后由调用方递增
/// `nudged_count`（投递失败不递增，下轮心跳重新纳入——频率天然受心跳周期
/// 约束，无独立去重时间戳）。
fn build_inspection(
    roster: &RosterFile,
    dream: Option<&str>,
    proposal: Option<&str>,
) -> (String, Vec<String>) {
    let active = roster
        .workers
        .iter()
        .filter(|w| !w.status.is_terminal())
        .collect::<Vec<_>>();
    let pending: Vec<_> = roster.escalations.iter().filter(|e| !e.resolved).collect();
    let to_nudge: Vec<_> = pending
        .iter()
        .filter(|e| e.nudged_count < ESCALATION_NUDGE_MAX)
        .take(3)
        .copied()
        .collect();

    let mut brief = String::from("[心跳巡检] ");
    let mut nudged_ids = Vec::new();
    if to_nudge.is_empty() {
        if !pending.is_empty() {
            brief.push_str(&format!(
                "未决升级 {} 项（已达催办上限，转为晨报与用户查阅）。",
                pending.len()
            ));
        }
    } else {
        brief.push_str(&format!("未决升级 {} 项，请优先处理：", pending.len()));
        for entry in &to_nudge {
            brief.push_str(&format!(
                "\n- {}（第 {} 次提醒；需用户裁决的用 send_message_to_user(L4) 指路）",
                truncate_chars(&entry.summary, 100),
                entry.nudged_count + 1
            ));
            nudged_ids.push(entry.id.clone());
        }
        let rest = pending.len() - to_nudge.len();
        if rest > 0 {
            brief.push_str(&format!(
                "\n（其余 {rest} 项已达催办上限，仅计数不逐条提醒）"
            ));
        }
        brief.push(' ');
    }
    if active.is_empty() {
        brief.push_str("当前无运行中的 worker。");
    } else {
        brief.push_str(&format!(
            "运行中 worker {} 个：{}。",
            active.len(),
            active
                .iter()
                .map(|w| format!("{}（{}）", w.title, status_text(w.status)))
                .collect::<Vec<_>>()
                .join("、")
        ));
    }
    let last_digest = roster.workers.iter().rev().find_map(|w| w.digest.clone());
    if let Some(digest) = last_digest {
        brief.push_str("最近结算：");
        brief.push_str(&digest);
    }
    if let Some(dream) = dream {
        brief.push('\n');
        brief.push_str(dream);
    }
    if let Some(proposal) = proposal {
        // 提案=建议不是授权（propose-then-act）：执行入口是 suggestion 的一键
        // 转委派，本 run 不得自行动手。
        brief.push_str("\n[机会提案候选] ");
        brief.push_str(proposal);
        brief.push_str(
            "\n你可以用 send_message_to_user(level=\"L3\", benefit=\"…\", cost=\"…\", \
             suggestion=\"<可一键转委派的行动>\") 向用户提案；提案只是建议，不要在本次 \
             run 内直接执行——用户点「转委派」或回话授权后才动手。",
        );
    }
    brief.push_str("本简报为系统例行检查，仅供你内部决策：默认静默，禁止仅因收到本简报而向用户发送消息（send_message_to_user）或转述简报内容；仅当发现 worker 失败且无法续派、或长时间停滞时，才向用户说明异常。");
    (brief, nudged_ids)
}

/// 催办留痕（A1-3）：本次纳入简报的升级条目逐条递增 `nudged_count`（读改写
/// 事务；仅投递成功后调用）。未收录 id（并发已 resolve 等）静默跳过。
fn nudge_escalations(partition: &ava_harness::transcript::UserPartition, ids: &[String]) {
    if ids.is_empty() {
        return;
    }
    let roster = RosterStore::new_in(partition);
    for id in ids {
        let result = roster.mutate(|file| {
            if let Some(entry) = file.escalations.iter_mut().find(|e| &e.id == id) {
                entry.nudged_count = entry.nudged_count.saturating_add(1);
            }
            Ok(())
        });
        if let Err(err) = result {
            tracing::warn!(escalation = %id, error = %err, "升级催办计数落盘失败");
        }
    }
}

/// 晨报简报：离线时长 + 素材池（降级/L1 汇总）+ 台账盘点 + 待升级项。
fn build_morning_report(roster: &RosterFile, offline_secs: u64, pool: &[String]) -> String {
    let mut brief = format!("[晨报] 你离线 {} 分钟，以下为期间要点。", offline_secs / 60);
    if pool.is_empty() {
        brief.push_str("\n静默素材：无。");
    } else {
        brief.push_str(&format!("\n静默素材 {} 条：", pool.len()));
        for entry in pool {
            brief.push_str("\n- ");
            brief.push_str(&truncate_chars(entry, POOL_ENTRY_MAX_CHARS));
        }
    }
    let active = roster
        .workers
        .iter()
        .filter(|w| !w.status.is_terminal())
        .collect::<Vec<_>>();
    if active.is_empty() {
        brief.push_str("\n台账：无运行中的 worker。");
    } else {
        brief.push_str(&format!(
            "\n台账：运行中 worker {} 个（{}）。",
            active.len(),
            active
                .iter()
                .map(|w| w.title.as_str())
                .collect::<Vec<_>>()
                .join("、")
        ));
    }
    let pending = roster.escalations.iter().filter(|e| !e.resolved).count();
    if pending > 0 {
        brief.push_str(&format!("待升级事项 {pending} 项，请提醒用户处理。"));
    }
    brief.push_str("\n将值得用户关注的事项合并为一条经 send_message_to_user 汇报；若素材与台账均无值得关注的变动，直接静默——不要向用户转述本简报的结构或例行内容。");
    brief
}

/// worker 状态的简报文案（`workspace_switch` 复用同一口径）。
pub(super) fn status_text(status: WorkerStatus) -> &'static str {
    match status {
        WorkerStatus::Provisioning => "预创建",
        WorkerStatus::Queued => "排队",
        WorkerStatus::Running => "运行中",
        WorkerStatus::Failed => "失败",
        WorkerStatus::Settled => "已结算",
    }
}

/// 按字符截断（超限追加 …；`workspace_switch` 复用）。
pub(super) fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

#[cfg(test)]
#[path = "heartbeat_tests.rs"]
mod tests;
