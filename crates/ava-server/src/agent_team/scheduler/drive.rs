//! 团队驱动循环：就绪集 → 推进波次 → 成员回合 → 轮间隙扩员 → 收敛判定。
//!
//! 调度**事件驱动**：每轮先由任务板/共识状态算出「谁有事可做」（就绪集），
//! 再推进本轮波次。并行与串行不是配置项，而是就绪人数自然涌现的结果——
//! 多人就绪即并发，仅一人就绪即串行，无人就绪即收敛退出。

use crate::agent_team::model::ConsensusState;
use crate::agent_team::team_session::TeamSession;

use super::board::render_board;
use super::event::{MemberTurnCtx, MemberTurnOutcome};
use super::policy::{
    member_input_from, phase_directive_summary, priority_wave, progress_fingerprint, ready_members,
};
use super::*;

/// 连续无进展轮数的收敛阈值（指纹连续相同视为停滞）。
const IDLE_ROUNDS_LIMIT: usize = 2;

impl TeamRuntime {
    /// 驱动协作（就绪集驱动，直至收敛 / 共识定稿 / 用户停止 / `max_turns` 兜底）。
    ///
    /// `team` 为运行期可变定义：运行中扩员（阶段四）在轮间隙把成员 phase 置
    /// active 并回写 team.json；其余字段运行期不变。
    pub(crate) async fn drive(
        &self,
        team: &mut TeamDef,
        history: Arc<tokio::sync::Mutex<TeamSession>>,
    ) {
        let topic = team.topic.clone();
        // 初始系统提示进入团队会话（持久化）并实时广播。
        self.append_system_notice(&format!("团队主题：{topic}"))
            .await;

        // `max_turns` 降级为安全上限（防失控），不再是主终止条件。
        let max_turns = team.max_turns.max(1);

        // run 宿主解析（M10d-2：成员回合经 run_host 驱动）；未装配则直接收尾。
        let host = match self.sessions.run_host() {
            Ok(host) => host,
            Err(e) => {
                tracing::error!(team = %self.team_id, error = %e, "run host 未装配，团队提前结束");
                self.update_state(TeamStatus::Finished, 0, None);
                self.running.store(false, Ordering::SeqCst);
                return;
            }
        };

        let mut turn = 0usize;
        let mut last_fingerprint: Option<u64> = None;
        let mut idle_rounds = 0usize;
        // 连续「全员故障收束」轮数：区分正常收敛与系统性故障收敛（如供应商失效）。
        let mut consecutive_failed_rounds = 0usize;
        while turn < max_turns && self.running.load(Ordering::SeqCst) {
            turn += 1;
            self.publish_progress(turn, None);

            let handles = self.active_handles();
            let active_ids: Vec<String> = handles.iter().map(|(id, _)| id.clone()).collect();
            // 轮初状态快照：任务板 / 共识是本轮就绪判定的唯一依据。
            let tasks = self.store.load_tasks(&team.team_id).ok();
            let consensus = self.store.load_consensus(&team.team_id).ok();
            // 事件就绪信号（阶段 3）：被提及但尚未消费的成员追加进就绪集。
            let mentioned = self.pending_mentions(team, &history);
            let ready = ready_members(
                team,
                &active_ids,
                tasks.as_ref(),
                consensus.as_ref(),
                &mentioned,
            );
            let wave = priority_wave(team, &ready);
            if wave.is_empty() {
                // 无人就绪：团队已达稳态（如全员在等审核），收敛退出，不再空转。
                if consecutive_failed_rounds >= IDLE_ROUNDS_LIMIT {
                    tracing::error!(
                        team = %self.team_id,
                        turn,
                        "就绪集为空且前序轮次全员故障，疑似系统性故障收敛"
                    );
                } else {
                    tracing::info!(team = %self.team_id, turn, "就绪集为空，团队收敛退出");
                }
                break;
            }

            if wave.len() > 1 {
                // 多人就绪 → 并行：共享本轮开始时的黑板条目快照，保证轮次内
                // 一致性（成员看不到彼此的中间变更）。参与成员以轮初句柄快照
                // 定格，轮内不装配扩员（扩员统一在轮间隙生效）。
                let board = self.build_board(team, &history).await;
                let status =
                    self.status_with_participation_from(team, tasks.as_ref(), consensus.as_ref());
                let mut task_handles = Vec::new();
                for (member_id, handle) in &handles {
                    if !wave.contains(member_id) {
                        continue;
                    }
                    let member_id = member_id.clone();
                    let handle = Arc::clone(handle);
                    let sessions = Arc::clone(&self.sessions);
                    let host = Arc::clone(&host);
                    let tx = self.tx.clone();
                    let names = self.member_names.clone();
                    let history = Arc::clone(&history);
                    let briefing = self.briefings.get(&member_id).cloned().unwrap_or_default();
                    let status = status.clone();
                    let feed = Arc::clone(&self.feed);
                    let team_name = self.team_name.clone();
                    // 未读增量：按该成员水位渲染（并行波次成员各自水位独立）。
                    let since = self.view_mark(&member_id);
                    let base = render_board(&team.topic, &board, &member_id, since);
                    let input = member_input_from(
                        team,
                        &member_id,
                        &base,
                        tasks.as_ref(),
                        consensus.as_ref(),
                    );
                    // 轮次信息系统提示的「本轮调度原因」：与调度指令同源（轮初快照）。
                    let directive_summary = phase_directive_summary(
                        team,
                        &member_id,
                        tasks.as_ref(),
                        consensus.as_ref(),
                    );
                    task_handles.push((
                        member_id.clone(),
                        tokio::spawn(async move {
                            Self::run_member_turn(MemberTurnCtx {
                                sessions: &sessions,
                                host: &host,
                                feed: &feed,
                                team_name: &team_name,
                                member_id: &member_id,
                                handle: &handle,
                                briefing: &briefing,
                                status: &status,
                                input: &input,
                                turn,
                                max_turns,
                                directive_summary: directive_summary.as_deref(),
                                tx: &tx,
                                names: &names,
                                history: &history,
                            })
                            .await
                        }),
                    ));
                }
                let mut outcomes = Vec::with_capacity(task_handles.len());
                for (id, h) in task_handles {
                    if let Ok(outcome) = h.await {
                        // 成功收束的成员推进未读水位（失败者保留未读，下轮重放）。
                        if outcome == MemberTurnOutcome::Completed {
                            self.advance_view_mark(&id, &board);
                        }
                        outcomes.push(outcome);
                    }
                }
                // 全员故障收束 → 计入连续失败轮次；任一成功即清零。
                if !outcomes.is_empty() && outcomes.iter().all(|o| *o == MemberTurnOutcome::Failed)
                {
                    consecutive_failed_rounds += 1;
                } else {
                    consecutive_failed_rounds = 0;
                }
            } else {
                // 仅一人就绪 → 串行：回合前刷新视角化历史与任务板/共识快照，
                // 让该成员看到上一轮（含并行轮）的全部产出。
                let tasks = self.store.load_tasks(&team.team_id).ok();
                let consensus = self.store.load_consensus(&team.team_id).ok();
                let member_id = &wave[0];
                if let Some((_, handle)) = handles.iter().find(|(id, _)| id == member_id) {
                    if self.running.load(Ordering::SeqCst) {
                        self.publish_progress(
                            turn,
                            self.member_names.get(member_id).map(String::as_str),
                        );
                        let (base, board) = self.format_input(team, &history, member_id).await;
                        let input = member_input_from(
                            team,
                            member_id,
                            &base,
                            tasks.as_ref(),
                            consensus.as_ref(),
                        );
                        let status = self.status_with_participation_from(
                            team,
                            tasks.as_ref(),
                            consensus.as_ref(),
                        );
                        let directive_summary = phase_directive_summary(
                            team,
                            member_id,
                            tasks.as_ref(),
                            consensus.as_ref(),
                        );
                        let outcome = Self::run_member_turn(MemberTurnCtx {
                            sessions: &self.sessions,
                            host: &host,
                            feed: &self.feed,
                            team_name: &self.team_name,
                            member_id,
                            handle,
                            briefing: self
                                .briefings
                                .get(member_id)
                                .map(String::as_str)
                                .unwrap_or(""),
                            status: &status,
                            input: &input,
                            turn,
                            max_turns,
                            directive_summary: directive_summary.as_deref(),
                            tx: &self.tx,
                            names: &self.member_names,
                            history: &history,
                        })
                        .await;
                        // 成功收束才推进未读水位（失败回合保留未读，下轮重放）。
                        if outcome == MemberTurnOutcome::Completed {
                            self.advance_view_mark(member_id, &board);
                        }
                        // 全员故障收束 → 计入连续失败轮次（串行波次仅一人）。
                        if outcome == MemberTurnOutcome::Failed {
                            consecutive_failed_rounds += 1;
                        } else {
                            consecutive_failed_rounds = 0;
                        }
                    }
                }
            }

            // 阶段四：轮间隙消费待扩员队列——本轮结束/下一轮开始的边界装配被
            // 提及的未参与成员（轮内不装配，统一在此生效，下一轮进入轮转）。
            self.process_pending_admits(team, turn).await;

            // 共识已定稿（Concluded）：目标闭环，提前结束避免空转收尾轮
            //（approved 不停——草案人尚需 ConsensusConclude 定稿）。
            let consensus_after = self.store.load_consensus(&team.team_id).ok();
            if matches!(
                &consensus_after,
                Some(c) if c.state == ConsensusState::Concluded
            ) {
                break;
            }

            // 停滞检测：任务板/共识/协调日志在本轮均无变化 → 无进展，连续
            // [`IDLE_ROUNDS_LIMIT`] 轮即收敛退出（取代「轮询到 max_turns」）。
            let tasks_after = self.store.load_tasks(&team.team_id).ok();
            let entries = history.lock().await.entries().len();
            let fingerprint =
                progress_fingerprint(tasks_after.as_ref(), consensus_after.as_ref(), entries);
            if last_fingerprint == Some(fingerprint) {
                idle_rounds += 1;
                if idle_rounds >= IDLE_ROUNDS_LIMIT {
                    if consecutive_failed_rounds >= IDLE_ROUNDS_LIMIT {
                        tracing::error!(
                            team = %self.team_id,
                            turn,
                            "连续无进展且轮次全员故障，疑似系统性故障收敛"
                        );
                    } else {
                        tracing::info!(team = %self.team_id, turn, "连续无进展，团队收敛退出");
                    }
                    break;
                }
            } else {
                idle_rounds = 0;
                last_fingerprint = Some(fingerprint);
            }
        }

        // 结束状态落盘统一为 Finished（状态枚举无 Stopped），广播文本区分
        // stopped / finished / finished_with_errors（后者为故障收敛语义锚点，
        // 供前端渲染故障提示）。
        let stopped = !self.running.load(Ordering::SeqCst);
        let error_ended = !stopped && consecutive_failed_rounds >= IDLE_ROUNDS_LIMIT;
        self.update_state(TeamStatus::Finished, turn, None);
        let status_text = if stopped {
            "stopped"
        } else if error_ended {
            "finished_with_errors"
        } else {
            "finished"
        };
        let _ = self.tx.send(SessionEvent::Notice {
            uuid: ava_harness::transcript::next_uuid(),
            kind: "TeamStatus".into(),
            text:
                serde_json::json!({ "team_id": self.team_id, "status": status_text, "turn": turn })
                    .to_string(),
            usage: None,
        });
        self.running.store(false, Ordering::SeqCst);
        // 通知 service 移除本运行时（map 只增不减会长期驻留句柄与缓存）。
        // notify_one 会留存一个 permit：即使 service 的等待任务晚于此处注册也能立即返回。
        self.finished.notify_one();
    }
}
