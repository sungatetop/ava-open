//! 成员回合驱动与实时事件透传（调度器只透传，不抄录产出）。

use ava_providers::InputContentBlock;

use crate::agent_team::feed::{deliverables_line, member_turn_line, ButlerFeed};
use crate::agent_team::team_session::TeamSession;
use crate::session_run::{
    RunInput, SessionEvent, SessionRunHandle, SessionRunHost, StartOutcome, UsageSnapshot,
};

use super::policy::{discipline_section, turn_info_section};
use super::*;

/// 成员回合超时提示阈值与间隔（提示不中断：长回合是合法状态，任务完成为核心
/// 目标；超时响应是向成员注入系统提示而非打断 run。首次提醒注入协调日志（成员
/// 下一轮黑板可见），后续提醒仅日志告警防黑板刷屏。真挂死由用户手动 stop 兜底，
/// 见 `TeamRuntime::stop` 的协作式中断链路）。
const MEMBER_TURN_REMIND_AFTER: std::time::Duration = std::time::Duration::from_secs(10 * 60);
const MEMBER_TURN_REMIND_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// 单个成员回合的收敛结果（供 drive 统计连续失败轮次，区分故障收敛与正常收敛）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MemberTurnOutcome {
    /// 正常收束（含 RunEnd 非错误、终端事件丢失但 run 已收尾、用户中断）。
    Completed,
    /// 故障收束（订阅/启动失败、事件通道关闭或 model_error）。
    Failed,
}

/// 超时注入的系统提示文案（纯函数，可测）：任务完成为核心目标 + 复杂任务先
/// 阶段性交付 + 剩余轮数预算，指引成员在长回合中管理交付节奏。
pub(crate) fn member_turn_reminder_tip(name: &str, turn: usize, max_turns: usize) -> String {
    let remaining = max_turns.saturating_sub(turn);
    let remind_minutes = MEMBER_TURN_REMIND_AFTER.as_secs() / 60;
    format!(
        "[系统提示 → {name}] 你当前回合已持续超过 {remind_minutes} 分钟。任务完成为核心目标：\
         复杂任务请先阶段性交付——把已有成果落盘到团队工作空间并更新任务板，再继续深入。\
         当前第 {turn} 轮 / 上限 {max_turns} 轮，剩余约 {remaining} 轮，请据此规划节奏。"
    )
}

/// 单个成员一轮的驱动参数（替代 11 个位置参数）。
pub(crate) struct MemberTurnCtx<'a> {
    pub(crate) sessions: &'a Arc<crate::sessions::SessionService>,
    pub(crate) host: &'a Arc<SessionRunHost>,
    /// butler 回流摘要出口（ADR-010 D2）：与 `AgentTeamService` 同一实例。
    pub(crate) feed: &'a Arc<ButlerFeed>,
    /// 团队显示名（摘要信件组装用）。
    pub(crate) team_name: &'a str,
    pub(crate) member_id: &'a str,
    pub(crate) handle: &'a Arc<SessionRunHandle>,
    pub(crate) briefing: &'a str,
    pub(crate) status: &'a str,
    pub(crate) input: &'a str,
    pub(crate) turn: usize,
    /// 团队轮次上限（供超时提示计算剩余预算）。
    pub(crate) max_turns: usize,
    /// 本轮调度原因摘要（轮次信息系统提示节用；`None` = 无明确阶段动作）。
    pub(crate) directive_summary: Option<&'a str>,
    pub(crate) tx: &'a broadcast::Sender<SessionEvent>,
    pub(crate) names: &'a std::collections::HashMap<String, String>,
    pub(crate) history: &'a Arc<tokio::sync::Mutex<TeamSession>>,
}

/// 组装成员本轮系统提示词（纯函数，可测）：静态简报 + 轮次信息 + 团队状态 +
/// 协作纪律四节。
///
/// 轮次信息与协作纪律每轮重申（成员每轮都能感知预算与发布义务）；团队状态为空
/// 时省略该节（避免空标题）。
pub(crate) fn compose_agent_prompt(
    briefing: &str,
    turn: usize,
    max_turns: usize,
    directive_summary: Option<&str>,
    status: &str,
) -> String {
    let mut out = briefing.to_string();
    out.push_str("\n\n");
    out.push_str(&turn_info_section(turn, max_turns, directive_summary));
    if !status.trim().is_empty() {
        out.push_str("\n\n## 团队当前状态\n");
        out.push_str(status.trim());
    }
    out.push_str("\n\n");
    out.push_str(&discipline_section());
    out
}

impl TeamRuntime {
    /// 广播运行进度（轮次 + 当前发言成员），同步落盘运行状态。
    pub(crate) fn publish_progress(&self, turn: usize, active_member: Option<&str>) {
        // 同步共享轮次：后台泵（干预/动作/消息/扩员）写入协调日志时按此盖章。
        self.current_turn.store(turn, Ordering::SeqCst);
        self.update_state(TeamStatus::Running, turn, active_member);
        let _ = self.tx.send(SessionEvent::Notice {
            uuid: ava_harness::transcript::next_uuid(),
            kind: "TeamStatus".into(),
            text: serde_json::json!({
                "team_id": self.team_id,
                "status": "running",
                "turn": turn,
                "active_member": active_member,
            })
            .to_string(),
            usage: None,
        });
    }
}

impl TeamRuntime {
    /// 执行单个成员的一轮：经 run_host 启动 run、消费事件流并广播。
    ///
    /// 调度器**只做实时透传**：成员产出的事实源是成员 transcript（引擎经
    /// transcript bridge 落盘），本函数不再抄录任何副本。成员消息广播分相标记
    /// （携带工具调用的中间叙述 `phase: "thinking"`，收尾正文 `phase: "final"`）；
    /// 静态简报已在句柄装配期绑定（`agent_prompt`），动态状态快照每轮经
    /// `RunInput.agent_prompt` 注入（对齐旧 uncached team_context 分节语义）。
    ///
    /// 返回 [`MemberTurnOutcome`] 供 drive 统计连续失败轮次。
    pub(crate) async fn run_member_turn(ctx: MemberTurnCtx<'_>) -> MemberTurnOutcome {
        let MemberTurnCtx {
            sessions,
            host,
            feed,
            team_name,
            member_id,
            handle,
            briefing,
            status,
            input,
            turn,
            max_turns,
            directive_summary,
            tx,
            names,
            history,
        } = ctx;
        // 订阅/启动失败的错误广播（run_end model_error 包装为 team_member_event）：
        // publish_progress 已先于本函数广播「发言中」，失败若静默 return，前端活跃
        // 徽标会空挂到下一轮 publish_progress 且消息区零反馈——经统一错误事件渲染
        // 成员错误行（applyMemberEvent 对 run_end model_error 的既有语义）。
        let broadcast_error = |msg: String| {
            let _ = tx.send(SessionEvent::Notice {
                uuid: ava_harness::transcript::next_uuid(),
                kind: "team_member_event".into(),
                text: serde_json::json!({
                    "member_id": member_id,
                    "name": names.get(member_id).map_or(member_id, |v| v.as_str()),
                    "turn": turn,
                    "event": SessionEvent::RunEnd {
                        run_id: String::new(),
                        outcome: "model_error".to_string(),
                        reason: Some(ava_harness::TurnReason::Error),
                        iterations: 0,
                        usage: UsageSnapshot::default(),
                        context: None,
                        errors: Some(vec![msg]),
                        uuid: ava_harness::transcript::next_uuid(),
                    },
                })
                .to_string(),
                usage: None,
            });
        };

        // 订阅先于启动（对齐 run_and_wait）：broadcast 缓冲保证启动与消费之间的事件不丢。
        // 程序化路径（团队调度无请求身份上下文）：座位分区解析（显式化）。
        let partition = sessions.partition_for_current();
        let mut rx = match sessions.subscribe(&partition, &handle.session_id).await {
            Ok(rx) => rx,
            Err(e) => {
                tracing::warn!(member = %member_id, error = %e, "订阅成员会话事件失败");
                broadcast_error(format!("成员会话事件订阅失败：{e}"));
                return MemberTurnOutcome::Failed;
            }
        };
        let agent_prompt =
            compose_agent_prompt(briefing, turn, max_turns, directive_summary, status);
        let run_input = RunInput {
            content: vec![InputContentBlock::Text {
                text: input.to_string(),
            }],
            agent_prompt: Some(agent_prompt),
            ..RunInput::default()
        };
        // 启动成员 run：上一轮未收尾时输入作为插话入队（非致命，继续等终态事件）。
        match host.start_run(&handle.session_id, run_input).await {
            Ok(StartOutcome::Started) => {}
            Ok(StartOutcome::Queued { .. }) => {
                tracing::warn!(member = %member_id, turn, "成员上一轮未收尾，本轮输入已入队");
            }
            // 成员 run 输入不带 force（Force 为用户交互面能力）；防御完备。
            Ok(StartOutcome::Forced) => {}
            Err(e) => {
                tracing::warn!(member = %member_id, turn, error = %e, "成员 run 启动失败");
                broadcast_error(format!("成员 run 启动失败：{e}"));
                return MemberTurnOutcome::Failed;
            }
        }

        // 实时事件透传：ToolStarted / ReasoningDelta / ToolFinished / AssistantDelta
        // 等经 catch-all 分支包装为 team_member_event 下发；产出落盘由引擎完成。
        // 超时提示（提示不中断）：每次 recv 带「下次提醒」截止时间，到点首次注入
        // 系统提示进协调日志（成员下一轮黑板可见）、后续仅日志告警，不 cancel run。
        let mut next_remind = tokio::time::Instant::now() + MEMBER_TURN_REMIND_AFTER;
        let mut reminder_injected = false;
        // 成员本轮最后一条 final 叙述（butler 回流摘要素材，ADR-010 D4）。
        let mut last_final: Option<String> = None;
        let end_outcome = loop {
            let event = match tokio::time::timeout_at(next_remind, rx.recv()).await {
                Ok(event) => match event {
                    Ok(event) => event,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!(member = %member_id, dropped = n, "成员事件订阅滞后");
                        // TurnEnd 可能落在被丢弃区间：run 已收尾则直接结束。
                        if host.is_busy(&handle.session_id).is_none() {
                            break MemberTurnOutcome::Completed;
                        }
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        break MemberTurnOutcome::Failed;
                    }
                },
                Err(_elapsed) => {
                    // 超时提示（不中断）：首次注入系统提示，后续仅日志告警防刷屏；
                    // 同时广播前端提醒（渲染锚点）。
                    if !reminder_injected {
                        reminder_injected = true;
                        let name = names
                            .get(member_id)
                            .cloned()
                            .unwrap_or_else(|| member_id.to_string());
                        let tip = member_turn_reminder_tip(&name, turn, max_turns);
                        let mut h = history.lock().await;
                        let _ = h.append_system(&tip, Some(turn));
                        tracing::warn!(member = %member_id, turn, "成员回合超时，已注入系统提示");
                    } else {
                        tracing::warn!(member = %member_id, turn, "成员回合持续超时（已注入过提示）");
                    }
                    let _ = tx.send(SessionEvent::Notice {
                        uuid: ava_harness::transcript::next_uuid(),
                        kind: "team_member_turn_reminder".into(),
                        text: serde_json::json!({
                            "member_id": member_id,
                            "name": names.get(member_id).map_or(member_id, |v| v.as_str()),
                            "turn": turn,
                            "elapsed_minutes": MEMBER_TURN_REMIND_AFTER.as_secs() / 60,
                        })
                        .to_string(),
                        usage: None,
                    });
                    next_remind += MEMBER_TURN_REMIND_INTERVAL;
                    continue;
                }
            };
            match event {
                SessionEvent::AssistantMessage { text, tool_calls, .. } => {
                    let phase = if tool_calls.is_empty() { "final" } else { "thinking" };
                    if phase == "final" && !text.trim().is_empty() {
                        last_final = Some(text.clone());
                    }
                    let payload = serde_json::json!({
                        "member_id": member_id,
                        "name": names.get(member_id).map_or(member_id, |v| v.as_str()),
                        "text": text,
                        "phase": phase,
                        "turn": turn,
                    });
                    let tagged = SessionEvent::Notice {
                        uuid: ava_harness::transcript::next_uuid(),
                        kind: "team_member_message".into(),
                        text: payload.to_string(),
                        usage: None,
                    };
                    let _ = tx.send(tagged);
                }
                SessionEvent::RunEnd {
                    ref outcome,
                    ref errors,
                    ..
                } => {
                    // run 终态单帧收束：模型错误记告警、中断记 info，其余静默收束。
                    let failed = outcome == "model_error";
                    if failed {
                        tracing::warn!(member = %member_id, error = ?errors, "成员 run 出错");
                    } else if outcome == "interrupted" {
                        tracing::info!(member = %member_id, "成员 run 被中断");
                    }
                    // 终态必须下发：前端据此落定该成员本轮的流式消息（pending=false）。
                    // 团队仍在运行时不会触发全局落定，缺这一帧会让「思考中」一直挂到下一轮，
                    // 且下一轮 delta 会续写进上一轮的 pending 消息。
                    let _ = tx.send(SessionEvent::Notice {
                        uuid: ava_harness::transcript::next_uuid(),
                        kind: "team_member_event".into(),
                        text: serde_json::json!({
                            "member_id": member_id,
                            "name": names.get(member_id).map_or(member_id, |v| v.as_str()),
                            "turn": turn,
                            "event": &event,
                        })
                        .to_string(),
                        usage: None,
                    });
                    // butler 回流：成员回合终态摘要（ADR-010 D1）。fire-and-forget，
                    // sink 未注入时静默丢弃；投递细节由 butler 侧 sink 收口。
                    feed.emit(member_turn_line(
                        team_name,
                        names.get(member_id).map_or(member_id, |v| v.as_str()),
                        turn,
                        outcome,
                        last_final.as_deref(),
                    ));
                    break if failed {
                        MemberTurnOutcome::Failed
                    } else {
                        MemberTurnOutcome::Completed
                    };
                }
                // 透传其余主循环事件（ReasoningDelta/AssistantDelta/ToolStart/
                // ToolEnd 等，serde 形态与 flat 信封同构：tag=type + snake_case），
                // 包装成员身份 + 轮次，供前端按「成员 × 轮次」渲染。
                SessionEvent::TurnStart { .. }
                | SessionEvent::AssistantDelta { .. }
                | SessionEvent::ReasoningDelta { .. }
                | SessionEvent::ToolCallStart { .. }
                | SessionEvent::ToolCallDelta { .. }
                | SessionEvent::ToolStart { .. }
                | SessionEvent::ToolProgress { .. }
                | SessionEvent::ToolEnd { .. }
                | SessionEvent::StepEnd { .. }
                | SessionEvent::UsageUpdated { .. }
                | SessionEvent::TurnEnd { .. } => {
                    let wrapped = SessionEvent::Notice {
                        uuid: ava_harness::transcript::next_uuid(),
                        kind: "team_member_event".into(),
                        text: serde_json::json!({
                            "member_id": member_id,
                            "name": names.get(member_id).map_or(member_id, |v| v.as_str()),
                            "turn": turn,
                            "event": &event,
                        })
                        .to_string(),
                        usage: None,
                    };
                    let _ = tx.send(wrapped);
                }
                // 成员交付宣告（Present 成功）：中继进团队共享流。live：包装
                // Notice 经 tx 广播（前端团队详情实时渲染交付卡片）；持久：追加
                // 协调日志（kind=team_deliverables），历史回读由投影还原。
                SessionEvent::DeliverablesPresented { files, .. } => {
                    let member_name = names.get(member_id).cloned().unwrap_or_else(|| member_id.to_string());
                    // butler 回流：交付宣告摘要（ADR-010 D1）；先于 payload 组装
                    // （json! 会 move files）。
                    let display_names: Vec<String> =
                        files.iter().map(|file| file.display.clone()).collect();
                    feed.emit(deliverables_line(team_name, &member_name, turn, &display_names));
                    let payload = serde_json::json!({
                        "member_id": member_id,
                        "name": names.get(member_id).map_or(member_id, |v| v.as_str()),
                        "turn": turn,
                        "files": files,
                    });
                    let text = payload.to_string();
                    let mut h = history.lock().await;
                    let _ = h.append(
                        TeamSessionEntry::team_deliverables(member_id, member_name, &text)
                            .with_turn(Some(turn)),
                    );
                    drop(h);
                    let _ = tx.send(SessionEvent::Notice {
                        uuid: ava_harness::transcript::next_uuid(),
                        kind: "team_deliverables".into(),
                        text,
                        usage: None,
                    });
                }
                // 领域事件（权限请求等）：成员无人值守，无法弹审批卡，忽略；
                // AI 审核结果（Auto 档 Critical 裁决）同样不中转（成员固定 Full 档）。
                SessionEvent::PermissionRequired { .. }
                | SessionEvent::ApprovalAutoReviewed { .. }
                | SessionEvent::DirectoryRequested { .. }
                | SessionEvent::QuestionRequested { .. }
                | SessionEvent::PlanProposed { .. }
                | SessionEvent::ApprovalResolved { .. }
                | SessionEvent::InputQueued { .. }
                | SessionEvent::InputInjected { .. }
                | SessionEvent::InputQueuedCancelled { .. }
                | SessionEvent::InputQueuedUpdated { .. }
                | SessionEvent::Notice { .. }
                | SessionEvent::CompactionStart { .. }
                | SessionEvent::CompactionSummary { .. }
                | SessionEvent::CompactionPrune { .. }
                | SessionEvent::CompactionEnd { .. }
                | SessionEvent::TodoUpdated { .. }
                | SessionEvent::SubagentStarted { .. }
                | SessionEvent::SubagentDone { .. }
                | SessionEvent::SubagentProgress { .. }
                | SessionEvent::TaskCreated { .. }
                | SessionEvent::TaskEnd { .. }
                | SessionEvent::Tombstone { .. }
                | SessionEvent::TurnContext { .. }
                | SessionEvent::ProviderRetrying { .. }
                | SessionEvent::HookExecuted { .. }
                | SessionEvent::WorkspaceChanges { .. }
                // 投影消息（message_upserted）：桌面端 live/reload 单一投影载荷，
                // 成员回放已由 AssistantMessage 透传覆盖，不重复转发。
                // 投影快照（messages_state）：WS 订阅即发的对齐帧，不经成员中继。
                // 投影基线/增量（projection_baseline/delta，Phase 3）：pill/闸门
                // 读数通道，面向成员会话自身 WS 订阅者，不经团队调度器中继。
                | SessionEvent::Message { .. }
                | SessionEvent::MessagesState { .. }
                | SessionEvent::ProjectionBaseline { .. }
                | SessionEvent::ProjectionDelta { .. } => {}
            }
        };
        end_outcome
    }
}
