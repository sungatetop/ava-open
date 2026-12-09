//! `events` — SessionEventSource（设计 §5.4 / D9）：worker 会话回合终态回灌。
//!
//! 全局 `RunEnd` 观察者（经 `SessionService::attach_settle_tap` 惰性装配）：
//! 台账中 `Running` 状态的 worker 会话结束时，读取其 transcript 最后一条
//! assistant 摘要，写入台账 digest（`set_digest` → `Settled`），并把「结算
//! 信件」以 user 消息投递 butler 会话（`send_delegated`，RunSource::Delegated
//! 审计）。但ler 消费信件后自主决定汇报 / 续派 / 静默。
//!
//! M1 简化（对齐 §9 分期）：信件即文本简报，不建独立 MailItem 类型；审批
//! 阻塞回灌（ApprovalBlocked）留 M2 approval_proxy；多 worker 突发完成的
//! 通知聚合由 `notification.rs` 在 send_message_to_user 侧裁决。

use std::sync::Arc;

use ava_harness::transcript::{TranscriptBlock, TranscriptItem};

use crate::butler::attention::{today_str, AttentionStore, SpendBucket};
use crate::seat::SeatOwner;
use crate::session_run::{SessionEvent, UsageSnapshot};
use crate::sessions::SessionService;

use super::roster::{RosterStore, WorkerStatus};

/// 结算摘要最大长度（字符）：信件正文中「最后输出」的截断上限。
pub(crate) const DIGEST_MAX_CHARS: usize = 200;

/// 装配全局结算观察者（main 装配期调用一次，`ButlerHost::ensure` 之后）。
pub fn attach(svc: &Arc<SessionService>, butler_session_id: String, seat: Arc<SeatOwner>) {
    let tap_svc = Arc::clone(svc);
    svc.attach_settle_tap(Arc::new(move |session_id, event| {
        handle_run_end(&tap_svc, &seat, &butler_session_id, session_id, event);
    }));
}

/// `RunEnd` 处理：门禁（但ler 自身 / 台账非 Running 一律跳过）→ 后台组装信件。
///
/// 门禁在同步闭包内完成（roster 内存读 + butler 自环检查），信件组装
/// （transcript 尾读 IO + send_delegated）交 tokio::spawn，不阻塞事件广播。
fn handle_run_end(
    svc: &Arc<SessionService>,
    seat: &Arc<SeatOwner>,
    butler_session_id: &str,
    session_id: &str,
    event: &SessionEvent,
) {
    let SessionEvent::RunEnd {
        outcome,
        iterations,
        errors,
        usage,
        ..
    } = event
    else {
        return;
    };
    // 座位失效（切号/登出）：旧座位的观察者不再记账/投递，避免跨用户写入。
    if !seat.is_active() {
        return;
    }
    // 记账（A3-2 §2.2②）：**必须前置于**下面两处门禁——管家自身回合也要进
    // `own_*` 桶，否则「感知并汇报自己的消耗」永远读到 0。
    let partition = seat.partition();
    record_turn_spend(partition, butler_session_id, session_id, usage);
    // 自环门禁：但ler 自身回合结束不回灌（它不在台账，双保险）。
    if session_id == butler_session_id {
        return;
    }
    // 仅 `Running` 的台账 worker 触发回灌：Settled / Failed / Provisioning
    // 不重复投递（Settled 幂等由 set_digest 保证，但信件只投一次）。
    let worker = match RosterStore::new_in(partition).worker(session_id) {
        Ok(Some(worker)) => worker,
        _ => return,
    };
    if worker.status != WorkerStatus::Running {
        return;
    }
    let settlement = Settlement {
        session_id: session_id.to_string(),
        worker_title: worker.title,
        created_at: worker.created_at,
        initiative: worker.initiative,
        outcome: outcome.clone(),
        iterations: *iterations,
        errors: errors.clone(),
    };
    let butler_session_id = butler_session_id.to_string();
    let seat = Arc::clone(seat);
    let svc = Arc::clone(svc);
    tokio::spawn(async move {
        deliver_settlement(&svc, &seat, &butler_session_id, &settlement).await;
    });
}

/// 一次 worker 结算的素材（tap 同步闭包内组装，spawn 后 owned 投递）。
struct Settlement {
    session_id: String,
    worker_title: String,
    /// 台账派发时刻（epoch 毫秒串；A3-2 时长记账的起点）。
    created_at: String,
    /// 所属立项（A3-1：结算信件首行附立项上下文）。
    initiative: Option<String>,
    outcome: String,
    iterations: u32,
    errors: Option<Vec<String>>,
}

/// 组装并投递结算信件：台账 digest 回写 + `send_delegated` 驱动但ler 消费。
async fn deliver_settlement(
    svc: &Arc<SessionService>,
    seat: &SeatOwner,
    butler_session_id: &str,
    settlement: &Settlement,
) {
    let session_id = &settlement.session_id;
    let partition = seat.partition();
    // 单次读 transcript：末条摘要 + 工具调用块计数（A3-2 §2.2③ 同源取数）。
    let (digest, tool_calls) = read_report(partition, session_id, DIGEST_MAX_CHARS);
    let brief = build_briefing(
        session_id,
        &settlement.worker_title,
        settlement.initiative.as_deref(),
        &settlement.outcome,
        settlement.iterations,
        &settlement.errors,
        digest,
    );

    // 台账投影：Running → Settled + digest（幂等，仅供看板与对账）。
    let roster = RosterStore::new_in(partition);
    if let Err(err) = roster.set_digest(session_id, &brief, &crate::utils::now_str()) {
        tracing::warn!(session_id, error = %err, "worker 台账 digest 回写失败");
    }

    // 时长 / 工具调用记账（A3-2 §2.2③）：放在 kill switch 之前——预算照记，
    // 只有信件受抑制；失败仅留痕（预算不得成为结算投递的前置）。
    let minutes = elapsed_minutes(&settlement.created_at);
    if let Err(err) =
        AttentionStore::new_in(partition).record_worker_session(&today_str(), minutes, tool_calls)
    {
        tracing::warn!(session_id, error = %err, "worker 时长/工具调用记账失败");
    }

    // 失败计数结算（A2-3）：completed 归零，否则递增；跃迁到 2 时组装复盘
    // 信件（只在跃迁点触发一次——第 3 次起失败已是台账事实，重派决策由
    // butler 基于记忆作出）。kill switch 下计数照记（台账事实），复盘信件
    // 随结算信件一并抑制。
    let succeeded = settlement.outcome == "completed";
    let mut retrospective: Option<String> = None;
    match roster.settle_fail_count(session_id, succeeded) {
        Ok(2) if !succeeded => {
            let fail_reason = roster
                .worker(session_id)
                .ok()
                .flatten()
                .and_then(|w| w.fail_reason);
            retrospective = Some(build_retrospective(
                session_id,
                &settlement.worker_title,
                fail_reason.as_deref(),
                &settlement.errors,
            ));
        }
        Ok(_) => {}
        Err(err) => tracing::warn!(session_id, error = %err, "worker 失败计数结算失败"),
    }

    // kill switch 门禁（§5.5）：紧急停止仅回写台账投影，不投递结算信件
    // （但ler 不被唤醒；用户可直接查看 worker 会话与台账）。
    if crate::butler::attention::AttentionStore::new_in(partition)
        .load()
        .kill_switch
    {
        tracing::info!(
            session_id,
            "kill switch 生效，结算信件已抑制（digest 已回写）"
        );
        return;
    }

    match super::letter::deliver(svc, butler_session_id, brief).await {
        Ok(()) => {
            tracing::info!(session_id, butler = %butler_session_id, "结算信件已投递但ler");
        }
        Err(err) => {
            // M1 不重试：但ler 会话缺失 / 队列拒绝时仅留痕（台账 digest 已回写，
            // 重启对账与用户手动查看兜底）。
            tracing::warn!(session_id, butler = %butler_session_id, error = %err, "结算信件投递失败");
        }
    }

    // 复盘信件（A2-3）：与结算信件同通道（同 run 合流为一次插话，自然行为
    // 无需去重）；投递失败仅留痕（fail_count 已落账，后续失败不再重复触发）。
    if let Some(retro) = retrospective {
        match super::letter::deliver(svc, butler_session_id, retro).await {
            Ok(()) => {
                tracing::info!(session_id, butler = %butler_session_id, "复盘信件已投递但ler");
            }
            Err(err) => {
                tracing::warn!(session_id, butler = %butler_session_id, error = %err, "复盘信件投递失败");
            }
        }
    }
}

/// 结算简报文本：outcome 文案 + 轮次 + 摘要 + 错误，附但ler 决策提示。
/// 归立项的 worker 首行附 `（立项：…）`（A3-1 §3.5：让管家按结算迭代判断立项
/// 整体走向，不新增汇总结算事件）。
fn build_briefing(
    session_id: &str,
    worker_title: &str,
    initiative: Option<&str>,
    outcome: &str,
    iterations: u32,
    errors: &Option<Vec<String>>,
    digest: Option<String>,
) -> String {
    let outcome_text = match outcome {
        "completed" => "已完成",
        "interrupted" => "被中断",
        "model_error" => "模型错误",
        "max_turns_exceeded" => "超出回合上限",
        other => other,
    };
    let mut brief = format!(
        "[worker 结算] 会话 {session_id}（{worker_title}）{outcome_text}，共 {iterations} 轮。"
    );
    if let Some(initiative) = initiative {
        brief.push_str(&format!("（立项：{initiative}）"));
    }
    if let Some(digest) = digest.as_deref() {
        brief.push_str("\n最后输出摘要：");
        brief.push_str(digest);
    }
    if let Some(first) = errors.as_ref().and_then(|errors| errors.first()) {
        brief.push_str("\n错误：");
        brief.push_str(first);
    }
    brief.push_str(
        "\n请决定后续动作：向用户汇报（send_message_to_user） / 继续派发（send_message_to_session） / 静默。若该会话已失败且无法续派，请按台账纪律在回复中标记原因。",
    );
    brief
}

/// 复盘请求信件文案（A2-3）：失败原因摘要 + SaveMemory 沉淀指引 + 不自动重派。
/// 失败原因取台账 fail_reason，缺省回退 RunEnd 首条错误，再缺省显式占位。
fn build_retrospective(
    session_id: &str,
    worker_title: &str,
    fail_reason: Option<&str>,
    errors: &Option<Vec<String>>,
) -> String {
    let reason = fail_reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            errors
                .as_ref()
                .and_then(|errs| errs.first())
                .map(|e| e.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "（无失败原因记录）".to_string());
    format!(
        "[复盘请求] worker {session_id}（{worker_title}）已连续失败 2 次：{reason}。\
         请复盘失败模式，把教训用 SaveMemory 沉淀（type=\"feedback\", scope=\"project\"，\
         标题加 [butler] 前缀）。不要自动重派——等用户指示，或你综合台账与记忆后再决定。"
    )
}

/// 回合记账（A3-2 §2.2②）：按 `own` / `worker` 分桶累加 token 与成本分。
/// 记账失败仅留痕（预算不得阻断结算链路）。
fn record_turn_spend(
    partition: &ava_harness::transcript::UserPartition,
    butler_session_id: &str,
    session_id: &str,
    usage: &UsageSnapshot,
) {
    let bucket = if session_id == butler_session_id {
        SpendBucket::Own
    } else {
        SpendBucket::Worker
    };
    let tokens = usage.input_tokens + usage.output_tokens;
    let cost_cents = (usage.cost_usd * 100.0).round().max(0.0) as u64;
    if let Err(err) =
        AttentionStore::new_in(partition).record_spend(&today_str(), bucket, tokens, cost_cents)
    {
        tracing::warn!(session_id, error = %err, "回合消耗记账失败");
    }
}

/// 台账 `created_at`（epoch 毫秒串）到现在经过的分钟数；解析失败按 0 计。
fn elapsed_minutes(created_at: &str) -> u64 {
    let Ok(start) = created_at.trim().parse::<u64>() else {
        tracing::warn!(created_at, "worker 派发时刻解析失败，时长按 0 计");
        return 0;
    };
    let now = crate::utils::now_str().parse::<u64>().unwrap_or(start);
    now.saturating_sub(start) / 60_000
}

/// transcript 尾读：最后一条 assistant 消息的首个 text 块，截断到
/// `max_chars`（按字符计，防止中文多字节截半）。`None` = 无 assistant 输出。
/// `pub(super)`：butler 模块树内复用（`tools/list_sessions` 的
/// `detail=progress` 末条输出摘要，A1-1 同款只读尾读）。
pub(super) fn last_assistant_digest(
    partition: &ava_harness::transcript::UserPartition,
    session_id: &str,
    max_chars: usize,
) -> Option<String> {
    let path = crate::utils::find_session_path(partition, session_id)?;
    let items = ava_harness::transcript::read_items(&path).ok()?;
    digest_from_items(&items, max_chars)
}

/// 单次 transcript 读同时产出「末条 assistant 摘要」与「工具调用块计数」
/// （A3-2 §2.2③：结算侧要计数，不必为此读两遍文件）。
pub(super) fn read_report(
    partition: &ava_harness::transcript::UserPartition,
    session_id: &str,
    max_chars: usize,
) -> (Option<String>, u64) {
    let Some(path) = crate::utils::find_session_path(partition, session_id) else {
        return (None, 0);
    };
    let Ok(items) = ava_harness::transcript::read_items(&path) else {
        return (None, 0);
    };
    let tool_calls = items
        .iter()
        .filter_map(|item| item.message.as_ref())
        .flat_map(|message| message.content.iter())
        .filter(|block| matches!(block, TranscriptBlock::ToolUse { .. }))
        .count() as u64;
    (digest_from_items(&items, max_chars), tool_calls)
}

/// 从 transcript items 提取末条 assistant 文本（截断）。
fn digest_from_items(items: &[TranscriptItem], max_chars: usize) -> Option<String> {
    let text = items
        .iter()
        .rev()
        .filter(|item| is_assistant_text(item))
        .find_map(|item| match &item.message {
            Some(message) => message.content.iter().find_map(|block| match block {
                TranscriptBlock::Text { text } if !text.trim().is_empty() => {
                    Some(text.trim().to_string())
                }
                _ => None,
            }),
            None => None,
        })?;
    Some(truncate_chars(&text, max_chars))
}

fn is_assistant_text(item: &TranscriptItem) -> bool {
    matches!(
        item,
        TranscriptItem {
            item_type,
            message: Some(_),
            ..
        } if item_type == "assistant"
    )
}

/// 按字符截断（超限追加 …）。
fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

#[cfg(test)]
#[path = "events_tests.rs"]
mod tests;
