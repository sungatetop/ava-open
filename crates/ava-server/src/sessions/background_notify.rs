//! 后台任务 settle → 会话通知接线（对齐 claude-code `<task-notification>`）。
//!
//! 直接订阅 [`ava_toolkit::jobs::JobRegistry::subscribe_settled`]：任务归属已由
//! `JobSpec::owner` 在 spawn 时内建，无需任何事后映射桥。结算事件经统一投递层
//! [`deliver_completion_notice`] 双通道投递（对齐 dsh tool-jobs 语义）：
//!
//! - **空闲会话**：以 `RunSource::Meta` run 唤醒开轮消费通知——通知文本并入
//!   meta 注入段（`meta_contexts`；`build_run_scope` 对 meta run 不注入主输入
//!   `content`，prompts 仅由 `meta_contexts` 构造），经装配以 meta user item
//!   落盘（前端不渲染为用户气泡，「未送达的完成通知是模型永远学不到的完成」）；
//!   连续唤醒计数达预算上限后不再拉起新 run，改走插话合并（方案 §6；预算为
//!   opt-in，缺省不封顶对齐 dsh unset 默认，用户下次输入拉起 run 后清零恢复）；
//! - **运行中会话**：`start_run` 忙碌裁决入队后撤回排队条目，改走 steering
//!   步间插话（同 turn 续步注入，不开启新轮）；撤回失败（已注入的竞态窗口）
//!   不重复投递。
//!
//! journal 语义（方案 §7）：shell 退出通知（[`inject`]）全程 volatile；worker
//! 结论通知（[`completion_delivery`]）busy 排队路径落 queued journal（重启随
//! 重建恢复），idle 唤醒路径无需 journal（结论直接以 run 输入落盘）。
//!
//! 过滤链：`awaited`（终态已被前台 `wait` 收集并随工具结果交付）与
//! `killed_by_model`（模型经 kill action 主动终止，工具结果即送达，settlement
//! 不再重复通知）均跳过；会话已删除（Weak 失效 / 懒恢复失败）静默跳过。
//!
//! 分层约束：`ava-toolkit` 不依赖业务层，订阅与投递由业务层（ava-server）承担。

use std::sync::{Arc, Weak};

use ava_toolkit::background::BackgroundManager;
use ava_toolkit::jobs::SettledEvent;

use super::{NoticeJournal, SessionService};
use crate::session_run::{RunInput, RunSource, StartOutcome};

/// 完成通知投递结果（唤醒预算计数的依据，方案 §6）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeliverOutcome {
    /// 已唤醒开新轮消费（meta run 拉起）。
    Woke,
    /// 已步间插话（busy 或唤醒降级）。
    Steered,
    /// 抑制（会话不可达 / run 拉起失败）。
    Suppressed,
}

/// 完成通知投递端口（assembly → 本层的解耦桥）：`(session_id, notice_text)`。
/// 同步闭包内部自行 spawn 异步投递（WorkerNotify 回调无 async 上下文）。
/// `SessionService::assembly_deps` 以 `weak_self` 捕获注入，upgrade 失败静默跳过。
pub(crate) type CompletionDelivery = Arc<dyn Fn(String, String) + Send + Sync>;

/// 装配后台任务完成通知（main 装配期调用一次，需 `SessionService` 已以 `Arc`
/// 形式存在）。订阅全局 jobs registry 的 settled 广播，按 owner 投递发起会话；
/// 服务被丢弃（Weak 失效）后投递自动跳过，registry 关闭时循环退出。
pub(super) fn attach(service: &Arc<SessionService>) {
    let weak = Arc::downgrade(service);
    let mut rx = BackgroundManager::shared().registry().subscribe_settled();
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(event) => inject(&weak, &event),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!(
                        missed = n,
                        "background settled events lagged, notifications dropped"
                    );
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

/// 完成通知统一投递（双通道，方案 §5）：空闲以 meta run 唤醒开轮（唤醒预算
/// 耗尽时改插话合并，方案 §6）；运行中撤回 `start_run` 忙碌裁决的排队条目改
/// 步间插话。返回 [`DeliverOutcome`] 供预算计数。`journal` 决定 busy 插话
/// 路径是否落 queued journal（方案 §7：worker 结论 Journaled / shell 退出
/// Volatile）。
pub(crate) async fn deliver_completion_notice(
    svc: &Arc<SessionService>,
    session_id: &str,
    notice_text: String,
    journal: NoticeJournal,
) -> DeliverOutcome {
    // 程序化路径（后台通知无请求身份上下文）：按座位分区解析（显式化，
    // 与 P4/P6 既定方向一致；会话句柄已在进程内时直接命中不受分区影响）。
    let partition = svc.partition_for_current();
    // 懒恢复会话句柄（重启后首通知触发恢复）；失败 = 会话已删除：静默跳过。
    if svc.get_or_load_handle(&partition, session_id).await.is_err() {
        return DeliverOutcome::Suppressed;
    }
    // 回合进行中：步间插话（busy 会话句柄必在），不排队——排队条目要等轮边界，
    // 插话在下一步模型调用前即可见（多通知合并为同一次输入）。
    if svc.is_session_busy(session_id).is_some() {
        return match svc.notify_session(session_id, &notice_text, journal) {
            Ok(()) => {
                tracing::debug!(session = %session_id, "completion notice steered (busy)");
                DeliverOutcome::Steered
            }
            Err(_) => DeliverOutcome::Suppressed,
        };
    }
    // 唤醒预算耗尽（方案 §6；opt-in 防自激链，缺省不封顶对齐 dsh unset 默认）：
    // 预算启用且连续由完成通知拉起的 meta run 已达上限，本条 settle 不再发起
    // start_run，改走插话合并（常驻 driver 拉取 steering 滞留时合并消费；计数
    // 不再递增，用户下次输入拉起 run 后清零恢复）。
    if svc.wake_budget_exhausted(session_id) {
        return match svc.notify_session(session_id, &notice_text, journal) {
            Ok(()) => {
                tracing::debug!(session = %session_id, "wake budget exhausted, completion notice steered");
                DeliverOutcome::Steered
            }
            Err(_) => DeliverOutcome::Suppressed,
        };
    }
    // 空闲：meta run 唤醒开轮。通知文本并入 meta 注入段（`meta_contexts`）：
    // `build_run_scope` 对 meta run 不注入主输入 `content`（prompts 仅由
    // `meta_contexts` 构造），文本放 `content` 会被静默丢弃（冒烟实测通知
    // 丢失）；经装配落盘为 meta user item（前端不渲染为用户气泡），形态
    // 与 busy 插话路径一致。
    let Some(host) = svc.runtime.run_host.get() else {
        return DeliverOutcome::Suppressed;
    };
    // 竞态窗口（Queued 撤回兜底）改插话时仍需文本，先留副本。
    let notice_for_steering = notice_text.clone();
    let input = RunInput {
        meta_contexts: vec![notice_text],
        source: RunSource::Meta,
        ..Default::default()
    };
    match host.start_run(session_id, input).await {
        Ok(StartOutcome::Started | StartOutcome::Forced) => {
            // 唤醒预算计数（方案 §6）：按投递结果计数，仅 Woke 递增。
            svc.record_wake(session_id);
            tracing::debug!(session = %session_id, "completion notice woke idle session");
            DeliverOutcome::Woke
        }
        // 竞态窗口：busy 判定后用户恰好拉起 run → 条目已入排队。撤回成功改插话
        // （免等轮边界）；撤回失败 = 条目已被注入（run 停止判定处消费），不重复。
        Ok(StartOutcome::Queued { item_id }) => {
            if svc
                .cancel_steering(&partition, session_id, &item_id)
                .await
                .unwrap_or(false)
            {
                let _ = svc.notify_session(session_id, &notice_for_steering, journal);
            }
            DeliverOutcome::Steered
        }
        Err(_) => DeliverOutcome::Suppressed,
    }
}

/// 把结算事件投递到发起会话（过滤链 + 容错：服务已丢弃/会话已删除 → 静默跳过）。
fn inject(weak: &Weak<SessionService>, event: &SettledEvent) {
    // 已被前台 wait 收集的终态不再重复通知。
    if event.awaited {
        return;
    }
    // 模型经 kill action 主动终止：kill 工具结果即送达，settlement 不再重复。
    if event.killed_by_model {
        return;
    }
    let Some(service) = weak.upgrade() else {
        return;
    };
    let owner = event.owner.as_str().to_string();
    let task_id = event.id.to_string();
    let command = event.label.clone();
    let exit_code = event.outcome.exit_code;
    let output_tail = event.output_tail.clone();
    // 投递由后台事件触发：spawn 异步执行（懒恢复句柄 + 双通道投递）。shell
    // 退出通知全程 volatile（方案 §7：重启后不恢复，与队列降级路径一致）。
    tokio::spawn(async move {
        let notice = crate::steering::background_exit_notice_text(
            &task_id,
            &command,
            exit_code,
            output_tail.as_deref(),
        );
        let outcome =
            deliver_completion_notice(&service, &owner, notice, NoticeJournal::Volatile).await;
        tracing::debug!(session = %owner, task_id, ?outcome, "background settled notification delivered");
    });
}

/// 完成通知投递回调装配（`SessionService::assembly_deps` 消费）：以自弱引用
/// 捕获服务，闭包内 spawn 异步投递；upgrade 失败（服务已销毁）静默跳过。
pub(super) fn completion_delivery(weak: Weak<SessionService>) -> CompletionDelivery {
    Arc::new(move |session_id: String, notice_text: String| {
        // Fn 闭包可重入：每次调用 clone 一份弱引用交给异步任务。
        let weak = weak.clone();
        tokio::spawn(async move {
            let Some(svc) = weak.upgrade() else { return };
            // worker 结论通知：busy 排队路径落 journal（方案 §7），无人在场时
            // 错过的结论随重启 queued journal 重建恢复。
            let outcome =
                deliver_completion_notice(&svc, &session_id, notice_text, NoticeJournal::Journaled)
                    .await;
            tracing::debug!(session = %session_id, ?outcome, "worker completion notification delivered");
        });
    })
}
