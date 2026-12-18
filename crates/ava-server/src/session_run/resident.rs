//! 常驻 session driver（方向 A：装配下沉 step 级收敛单层循环，对齐 dsh
//! `ReactLoopAgent` 循环骨架）。
//!
//! 两层循环结构：
//! - **外层 driver task**（[`SessionResident::spawn_drive`]）：挂起等投递 →
//!   [`SessionRunHost::claim_next_run`] 拉取输入（follow-up 优先，其次
//!   steering 滞留；pending_force 优先）→ journal 配对 →
//!   [`SessionRunHost::run_resident_once`] 开一次 run。run 正常收口继续
//!   拉起排队输入；用户取消（keepInbox）后挂起，pending_force 例外立即拉起；
//!   装配失败仅留痕继续循环。
//! - **内核常驻循环**（`run_agent_loop_resident`）：run 内多轮续跑，空闲边界
//!   经 [`ResidentInbox`]（harness `Inbox` 端口）消费 follow-up 开新轮 /
//!   steering 续步；inbox 空挂起 `wait_idle`；虚假唤醒收口返回控制权。
//!
//! busy/active 生命周期 = `run_resident_once` 作用域（guard 兜底 panic）：
//! 内核空闲边界发 `AgentEnd` 后仍可能被唤醒续轮，故清理只在 run 整体收口
//! 处执行；会话级取消令牌仅散场 driver（`cancel_run` 置位 run 级令牌，不
//! 触碰 driver）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use ava_harness::message::AgentMessage;
use ava_harness::Inbox;
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

use crate::session_run::RunInput;
use crate::steering::{entry_to_agent_message, PendingMessage, SteeringQueue};

/// 门面依赖标记（保留接线点语义）：单层循环下装配全部经宿主
/// `assemble_run` 完成，provider/tools 不再有独立快照——unit struct 维持
/// `with_facade_deps` 接线与常驻启用开关（`None` 时回退 per-run spawn）。
#[derive(Clone, Default)]
pub(crate) struct FacadeDeps;

/// 外层 driver 一次 run 的收口归类：`run_resident_once` 据此决定继续拉起
/// 还是挂起。`Cancelled` = 用户主动取消收口（keepInbox：排队输入留队不自动
/// 消费；`pending_force` 例外经 [`SessionRunHost::has_pending_force`] 检测后
/// 立即拉起）。`Normal` = 正常完成 / 虚假唤醒 / panic / loop 错误（合成终态
/// 已进流）→ 继续拉起排队输入。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunExit {
    Normal,
    Cancelled,
}

/// 常驻 session driver：持有会话级 inbox（跨 run 存活）与投递侧表。
#[derive(Clone)]
pub(crate) struct SessionResident {
    /// 会话级 inbox（投递/唤醒；跨 run 存活，与句柄 steering 队列同源）。
    pub(crate) inbox: Arc<SteeringQueue>,
    pub(crate) session_id: String,
    /// driver 级取消令牌（散场用；`cancel_run` 置位的是 run 级令牌，二者分离）。
    pub(crate) cancel: CancellationToken,
    /// 宿主弱引用（外层循环经 `claim_next_run` / `run_resident_once` 拉起
    /// run；宿主释放 → driver 收口，`ensure_resident` 存活探测自愈重建）。
    host: Weak<super::SessionRunHost>,
    /// driver task 句柄（spawn 后自持）：`is_dead` 存活探测与宿主自愈重建的
    /// 依据（诊断 D2——driver 异常收口后宿主可感知并重建）。
    drive: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
    /// 投递条目 → 运行时覆盖字段侧表（`item_id → super::TurnOverrides`）：
    /// `deliver` 把完整 `RunInput` 的 content 进 follow-up 分区、其余覆盖字段
    /// 存此表，外层拉取 / 内核 turn 边界按条目 id 合并重建（幂等 take-once）。
    pub(crate) overrides: Arc<Mutex<HashMap<String, super::TurnOverrides>>>,
}

impl SessionResident {
    /// 构造常驻 driver（会话级取消令牌独立于 run 级）。
    pub(crate) fn new(
        inbox: Arc<SteeringQueue>,
        session_id: String,
        host: Weak<super::SessionRunHost>,
    ) -> Self {
        Self {
            inbox,
            session_id,
            cancel: CancellationToken::new(),
            host,
            drive: Arc::new(Mutex::new(None)),
            overrides: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 散场常驻 driver：置位 driver 级令牌使外层循环收口（会话删除路径；
    /// 不影响正在收尾的 run——run 内部使用 run 级令牌）。
    pub(crate) fn cancel(&self) {
        self.cancel.cancel();
    }

    /// 投递一条完整输入到会话 inbox（next-turn 分区），唤醒外层 driver 续跑。
    ///
    /// 完整 `RunInput` 字段保留：`content` 进 follow-up 主输入；`model` /
    /// `reasoning_effort` / `agent_prompt` / `temperature` / `max_output_tokens` /
    /// `tool_allowlist` / `blocked_tools` / `mcp_servers` / `output_tool` /
    /// `tool_search_mode` 等运行时覆盖字段随条目暂存侧表——外层拉取或内核
    /// turn 边界（`claim_next_turn`）消费条目时按 id 合并重建完整输入。
    /// 唤醒由 `push_follow_up` 内部 `notify_one` 完成，无需额外 notify。
    ///
    /// 返回条目 id：与 `InputQueued` 事件 / journal 配对 / 撤回编辑定位同源。
    pub(crate) fn deliver(&self, input: RunInput) -> String {
        let overrides = super::TurnOverrides::from_input(&input);
        let message = PendingMessage {
            content: input.content,
            meta: false,
        };
        let id = self.inbox.push_follow_up(message);
        self.overrides
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), overrides);
        id
    }

    /// spawn 外层 driver task（每会话一次，惰性）：挂起等投递 → 拉取输入 →
    /// journal 配对 → 开 run。JoinHandle 由 resident 自持（`is_dead` 探测）。
    pub(crate) fn spawn_drive(self: &Arc<Self>) {
        let resident = Arc::clone(self);
        let join = tokio::spawn(async move {
            let sid = resident.session_id.clone();
            loop {
                if resident.cancel.is_cancelled() {
                    break;
                }
                let Some(host) = resident.host.upgrade() else {
                    tracing::debug!(session_id = %sid, "宿主已释放，常驻 driver 收口");
                    break;
                };
                let Some(handle) = host.handle(&sid) else {
                    // 句柄未注册（测试直构 / 会话刚删除）：挂起等投递，不 busy-spin。
                    tokio::select! {
                        _ = resident.cancel.cancelled() => break,
                        _ = resident.inbox.wait_delivery() => continue,
                    }
                };
                // 拉取下一条输入：follow-up 优先，其次 steering 滞留（meta run）。
                // pending_force 优先（run 收尾暂存的强推输入立即消费）。空 →
                // 挂起等投递（用户取消散场同步收口）。
                let Some((mut input, claim)) = host.claim_next_run(&sid, &resident.inbox) else {
                    tokio::select! {
                        _ = resident.cancel.cancelled() => break,
                        _ = resident.inbox.wait_delivery() => continue,
                    }
                };
                // 侧表覆盖合并（take-once）：`deliver` 暂存的运行时覆盖字段按
                // 条目 id 取回合并（source / model / 工具面等；首轮装配消费——
                // Retry/Delegated/Butler 等 source 基线在此恢复，装配
                // `appends_user` 判定依赖它，丢失会把空输入 Retry run 错置为
                // User source 落盘空 user item）。侧表未命中（busy 排队等非
                // 投递路径条目）保持 take_pull_up_input 的 User/Meta 基线。
                if let Some(entry_id) = &claim.entry_id {
                    if let Some(overrides) = resident
                        .overrides
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(entry_id)
                    {
                        input = overrides.apply(input);
                    }
                }
                // journal 配对：journaled 条目与 queued journal 配对移除（重启
                // 不复活）；空闲直投条目无 queued 记录（journal_ids 空）；通知
                // 类 id 无 queued 记录，配对重放 no-op；pending_force 无队列
                // 条目（journal_ids 为空）。
                for id in &claim.journal_ids {
                    crate::session_run::queue_journal::record_injected(&handle.bridge(), id);
                }
                match host.run_resident_once(&resident, input).await {
                    Ok(RunExit::Normal) => {}
                    Ok(RunExit::Cancelled) => {
                        // keepInbox：用户取消后排队输入留队，不自动拉起。强推
                        // 例外：cancel 后暂存的 pending_force 立即消费。
                        if host.has_pending_force(&sid) {
                            continue;
                        }
                        // 代际感知等待：run 期间 push 累积的 `Notify` 陈旧许可
                        // （无等待者时 `notify_one` 存单许可）不得触发拉起——
                        // since 在分支入口读取（涵盖 run 期间全部 push），仅
                        // 中止后的真实新投递（序号推进越过 since）恢复拉起。
                        let since = resident.inbox.delivery_seq();
                        tokio::select! {
                            _ = resident.cancel.cancelled() => break,
                            _ = resident.inbox.wait_new_delivery(since) => continue,
                        }
                    }
                    Err(error) => {
                        // 装配/运行前置失败（veto 拒绝 / 装配 Err）：终态已进
                        // 流，留痕后继续循环拉起排队输入。
                        tracing::warn!(session_id = %sid, error = %error, "常驻 run 前置失败");
                    }
                }
            }
        });
        *self
            .drive
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(join);
    }

    /// 常驻 driver 存活探测：driver task 已收口（散场 / 异常返回）返回 `true`。
    /// 尚未 spawn（`None`）视为存活——`ensure_resident` 构造后立即 spawn。
    pub(crate) fn is_dead(&self) -> bool {
        self.drive
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(tokio::task::JoinHandle::is_finished)
    }
}

/// 内核常驻循环的 inbox 端口桥（harness `Inbox`）：claim/drain 取 steering
/// 分区（step 插话 + 通知），claim_next_turn 取 follow-up 条目（一条一轮，
/// D-019）并按条目 id 合并覆盖字段刷新 turn 覆盖槽，wait_idle 挂起等投递。
pub(crate) struct ResidentInbox {
    resident: Arc<SessionResident>,
    /// 句柄引用：turn 覆盖槽写入（claim_next_turn 消费条目时刷新基线）。
    handle: Arc<super::SessionRunHandle>,
}

impl ResidentInbox {
    pub(crate) fn new(
        resident: Arc<SessionResident>,
        handle: Arc<super::SessionRunHandle>,
    ) -> Self {
        Self { resident, handle }
    }
}

impl Inbox for ResidentInbox {
    fn claim(&self) -> BoxFuture<'_, Vec<AgentMessage>> {
        Box::pin(async {
            let entries = self.resident.inbox.take_steering_entries();
            // 人类插话 = 人类直接主导（方案 §4.4 turn 级更新点）：本 turn 内出现
            // 用户 steering 后，后续 step 的 goal 工具权限按 DirectHuman 判定；
            // 通知类（meta）条目不改变来源，保持 fail-closed。
            if entries.iter().any(|entry| !entry.message.meta) {
                self.handle.turn_source.store(
                    super::TurnSource::DirectHuman as u8,
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
            entries.into_iter().map(entry_to_agent_message).collect()
        })
    }

    fn claim_next_turn(&self) -> BoxFuture<'_, Vec<AgentMessage>> {
        Box::pin(async {
            let Some(entry) = self.resident.inbox.pop_follow_up_entry() else {
                return Vec::new();
            };
            // turn 边界来源刷新：用户输入拉起的 turn = DirectHuman；仅 meta
            // 注入（通知 / 系统 follow-up）= NonHuman（无人类在场，goal 工具的
            // create / edit / pause / resume 不可用）。
            let source = if entry.message.meta {
                super::TurnSource::NonHuman
            } else {
                super::TurnSource::DirectHuman
            };
            self.handle
                .turn_source
                .store(source as u8, std::sync::atomic::Ordering::Relaxed);
            // 空闲边界曾把 busy 降级为 `ResidentIdle`（`on_run_boundary` 钩子）：
            // 内核唤醒续轮即恢复「回合进行中」，权威运行态重新可见。
            if let Some(host) = self.resident.host.upgrade() {
                host.busy
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(self.resident.session_id.clone(), super::BusyKind::Turn);
            }
            // 覆盖槽刷新（take-once）：投递侧表按条目 id 取走覆盖字段写入
            // turn 覆盖槽，per-step refresh（prepare_request）以槽值与装配期
            // 基线比对产出请求覆写。侧表未命中（`start_run` 忙碌分支排队的
            // 常规用户消息等非投递路径条目）→ 槽重置为默认面。
            let overrides = self
                .resident
                .overrides
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&entry.id)
                .unwrap_or_default();
            let meta_contexts = overrides.meta_contexts.clone();
            *self
                .handle
                .turn_overrides
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(overrides);
            // meta_contexts 随轮注入（turn 级 RunInput 生命周期）：覆盖槽的 meta
            // 段作为独立 user 消息附在轮输入之后（对齐装配期 `prepare_run_input`
            // 的 meta 注入语义——turn 边界与 run 起始同口径）。
            let mut messages = vec![entry_to_agent_message(entry)];
            messages.extend(meta_contexts.into_iter().map(AgentMessage::user_text));
            messages
        })
    }

    fn has_pending(&self) -> bool {
        self.resident.inbox.has_pending()
    }

    fn wait_idle(&self) -> BoxFuture<'_, ()> {
        Box::pin(self.resident.inbox.wait_delivery())
    }
}

#[cfg(test)]
#[path = "resident_tests.rs"]
mod tests;
