//! 智能体团队调度器（阶段 C：运行 + 视角化上下文）。
//!
//! 驱动团队成员作为**对等主智能体**围绕主题协作：
//! - 每个成员持有独立 run 句柄（`SessionService::build_team_member_handle`），绑定
//!   **团队公共工作空间**（`.teams/<teamId>/`，全体成员共享），
//!   排除 goal 与子 Agent 编排工具（M10d-2 起回合经 run_host 路径驱动）。
//! - 每轮为成员构造**黑板输入**：成员产出从成员 transcripts 重建（单一事实源——
//!   无工具调用的 assistant 文本即对外收尾产出），协调面事件（上帝视角输入 /
//!   系统事件 / 团队动作）取自协调日志：
//!   - 他人输出 → `[发言人: {member_id}]:` 前缀；
//!   - 上帝视角输入 / 系统事件 → `[系统提示]:`；
//!   - 团队动作 → `[团队动作] {who}：`；
//!   - 定向消息（member_message）按观看者过滤渲染：target 全文 / sender 回执 /
//!     旁人信封摘要（`render_board`）。
//! - 支持**上帝视角干预**：用户运行中即时注入消息（mpsc channel），可 `@成员` 定向。
//! - 按**就绪集**调度：每轮由任务板/共识状态算出谁有事可做，多人就绪即并行、
//!   仅一人就绪即串行、无人就绪即收敛退出（并行串行自然涌现，非配置项）。
//! - 成员消息流经团队事件广播推送前端（复用 `SessionEvent`，与主会话渲染一致）；
//!   调度器**只做实时透传**，不抄录任何产出副本（回放由成员 transcript 投影）。
//!
//! 任务看板与共识工具在阶段 D 接入。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tokio::sync::{broadcast, mpsc};
use tracing::Instrument;

use crate::session_run::{SessionEvent, SessionRunHandle};
use ava_harness::transcript::UserPartition;
use ava_telemetry::SessionTraceAnchor;

use super::board_cache::{BoardCache, BoardLine};

use crate::agent_team::model::{
    CoordMode, MemberPhase, MemberRole, TeamConsensus, TeamDef, TeamMember, TeamState, TeamStatus,
    TeamTasks,
};
use crate::agent_team::store::AgentTeamStore;
use crate::agent_team::team_session::{TeamSession, TeamSessionEntry};
use crate::agent_team::tools::{team_tools, MemberMessage};

/// 成员 run 句柄表（`TeamRuntime::members` 字段类型别名）。
type MemberHandles = Arc<std::sync::RwLock<Vec<(String, Arc<SessionRunHandle>)>>>;

/// 团队运行时：持有团队运行状态、共享 history（持久化团队会话）、成员 run 句柄与
/// 会话服务引用（run_host 解析 + 事件订阅）。
pub struct TeamRuntime {
    team_id: String,
    store: AgentTeamStore,
    /// 团队事件广播（前端 WS 订阅）。
    tx: broadcast::Sender<SessionEvent>,
    /// 是否正在运行。
    running: Arc<AtomicBool>,
    /// 会话服务（run_host 解析 + 成员会话事件订阅）。
    sessions: Arc<crate::sessions::SessionService>,
    /// 团队归属用户分区（ADR-008）：启动时由请求 `Identity` 定格，成员句柄装配
    /// 与 sidechain 反查一律使用该分区（运行期不随登录/切号漂移）。
    partition: UserPartition,
    /// 成员 run 句柄（member_id → handle，M10d-2 起经 run_host 驱动回合）。
    ///
    /// 锁说明（阶段四动态扩员）：`std::sync::RwLock`，运行中被 admit 在轮间隙写入；
    /// 驱动循环与 stop 均先克隆快照再消费，**不持锁跨 await**。中毒一律
    /// `into_inner()` 恢复（与 board_cache 同策略）。
    ///
    /// `Arc` 包裹：用户消息泵需读取实时句柄快照向运行中成员投递插话，而泵不能
    /// 持有 `Arc<TeamRuntime>`（runtime 持有干预通道发送端，会形成引用环导致
    /// 泵永不退出）。
    members: MemberHandles,
    /// 成员静态简报（member_id → briefing，装配时定格入句柄绑定）。
    briefings: std::collections::HashMap<String, String>,
    /// 成员显示名映射。
    member_names: std::collections::HashMap<String, String>,
    /// 团队权威会话（`team_sessions.jsonl`，视角化数据源，持久化）。
    history: Arc<tokio::sync::Mutex<TeamSession>>,
    /// 上帝视角干预通道（运行中即时注入）。
    intervention_tx: Option<mpsc::UnboundedSender<GodInput>>,
    /// 团队编排 trace 锚点（一会话一 trace：团队作为独立 trace 根）。
    anchor: SessionTraceAnchor,
    /// 黑板增量缓存（阶段三）：协调条目增量合并，避免每轮全量重读重建。
    /// 以 `Arc` 持有：映射与快照在 `spawn_blocking` 内完成（不阻塞事件循环）。
    board_cache: Arc<std::sync::Mutex<BoardCache>>,
    /// 每成员未读水位（阶段 2）：member_id → 已消费条目的最大 ts。
    ///
    /// 消息进流即未读；成员回合组装输入时按水位渲染未读增量并推进水位。插话
    /// 投递（运行中）同样推进该成员水位——插话内容已直接进入其对话流，无需在
    /// 下一轮黑板重复呈现。
    view_marks: Arc<std::sync::Mutex<std::collections::HashMap<String, u64>>>,
    /// 团队公共工作空间根（运行中扩员装配成员会话复用）。
    team_ws: PathBuf,
    /// 花名册摘要（运行中扩员装配团队工具复用：分派校验 + 工具描述注入）。
    roster: Vec<(String, String)>,
    /// 团队动作通道发送端（扩员装配工具复用；持发送端保活动作泵接收端）。
    action_tx: mpsc::UnboundedSender<(String, String)>,
    /// 定向消息通道发送端（扩员装配工具复用；持发送端保活消息泵接收端）。
    message_tx: mpsc::UnboundedSender<MemberMessage>,
    /// 待扩员队列（阶段四）：干预链路写入被提及的未参与成员 id，轮间隙消费装配。
    pending_admits: Arc<std::sync::Mutex<Vec<String>>>,
    /// 运行结束信号（drive 收尾时 notify）：service 据此从 `runtimes` 表移除
    /// 已结束的运行时，避免 map 只增不减导致句柄/缓存长期驻留。
    finished: Arc<tokio::sync::Notify>,
    /// 运行态内存镜像（节流落盘，见 [`TeamRuntime::update_state`]）。
    state: std::sync::Mutex<StateTrack>,
    /// 当前团队轮次（1-based；0 = 尚未进入首轮）。
    ///
    /// 协调日志写入点分散在轮循环（`drive`）与四个后台泵（干预 / 动作 / 定向消息 /
    /// 扩员）中，泵不持有轮次上下文；此处以共享原子量统一盖章，`TeamMessageRead`
    /// 的 `since_turn` 直接按条目上的轮次过滤（不再用 system 条目时间戳近似）。
    current_turn: Arc<std::sync::atomic::AtomicUsize>,
    /// 团队显示名（摘要信件组装用，启动时定格）。
    team_name: String,
    /// butler 回流摘要出口（ADR-010 D2）：与 `AgentTeamService` 同一实例。
    feed: Arc<super::feed::ButlerFeed>,
}

/// 运行态内存镜像：`state` 为该团队最新状态，`last_flush` 为上次落盘时刻。
///
/// 状态高频变更（每轮 + 每成员回合），逐次落盘会让 `state.json` 写入压满
/// 成员回合链路；此处合并为最多每 [`STATE_FLUSH_INTERVAL`] 落盘一次，终态
/// （非 Running）立即落盘保证持久语义。
struct StateTrack {
    state: TeamState,
    last_flush: std::time::Instant,
}

/// 运行态最小落盘间隔（合并抖动写）。
const STATE_FLUSH_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);

/// 把共享轮次计数器读成条目盖章值（0 = 尚未进入首轮 → `None`）。
fn stamp_turn(turn: &std::sync::atomic::AtomicUsize) -> Option<usize> {
    match turn.load(Ordering::SeqCst) {
        0 => None,
        n => Some(n),
    }
}

/// 用户消息（成员化：人类用户与智能体成员同构，消息进同一团队消息流）。
#[derive(Debug, Clone)]
pub struct GodInput {
    /// 消息正文（不含任何前缀；落流时以用户成员身份发布）。
    pub text: String,
    /// 运行中动态扩员（阶段四）：被提及但未参与当前运行的成员 id。调度器在轮
    /// 间隙装配其 run 句柄并加入后续轮转（并行模式轮内不装配，保持快照一致性）。
    pub admit: Vec<String>,
    /// 定向投递目标（mention 命中的参与成员）：仅这些成员收到运行中插话；
    /// 为空表示广播给全部运行中成员。
    pub targets: Vec<String>,
}

impl TeamRuntime {
    /// 启动团队运行。
    ///
    /// `only` 为 mention 定向启动的成员子集（member_id 列表）：`None` 全员启动；
    /// `Some` 仅装配被提及成员的 run 句柄（花名册/简报保持全量，被启动成员仍可见
    /// 整队并协作）。提及无一命中花名册时回退全员并落盘系统提示。
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn start(
        team: &TeamDef,
        store: AgentTeamStore,
        sessions: Arc<crate::sessions::SessionService>,
        feed: Arc<super::feed::ButlerFeed>,
        partition: UserPartition,
        tx: broadcast::Sender<SessionEvent>,
        running: Arc<AtomicBool>,
        only: Option<&[String]>,
    ) -> Result<Arc<TeamRuntime>, String> {
        // 团队权威会话：加载或创建 `team_sessions.jsonl`（独立于常规会话）。
        let team_session = store.team_session(&team.team_id)?;
        // 团队动作通道：成员团队工具的变更动作 → 泵入共享会话（队友可感知）。
        // （阶段四起发送端持于 runtime：运行中扩员装配新成员工具复用。）
        let (action_tx, mut action_rx): (_, mpsc::UnboundedReceiver<(String, String)>) =
            mpsc::unbounded_channel();
        // 成员定向消息通道：`TeamSendMessage` → 泵入协调日志（member_message 条目）
        // 并实时广播前端。定向消息是协调面事实（区别于动作通知），走独立通道。
        let (message_tx, mut message_rx): (_, mpsc::UnboundedReceiver<MemberMessage>) =
            mpsc::unbounded_channel();
        let mut runtime = Arc::new(TeamRuntime {
            team_id: team.team_id.clone(),
            store,
            tx: tx.clone(),
            running: Arc::clone(&running),
            sessions: Arc::clone(&sessions),
            team_name: team.name.clone(),
            feed,
            partition,
            members: Arc::new(std::sync::RwLock::new(Vec::new())),
            briefings: std::collections::HashMap::new(),
            member_names: team
                .members
                .iter()
                .map(|m| (m.member_id.clone(), m.name.clone()))
                .collect(),
            history: Arc::new(tokio::sync::Mutex::new(team_session)),
            intervention_tx: None,
            anchor: SessionTraceAnchor::new_root(&team.team_id),
            board_cache: Arc::new(std::sync::Mutex::new(BoardCache::default())),
            view_marks: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            team_ws: PathBuf::new(),
            roster: Vec::new(),
            action_tx: action_tx.clone(),
            message_tx: message_tx.clone(),
            pending_admits: Arc::new(std::sync::Mutex::new(Vec::new())),
            finished: Arc::new(tokio::sync::Notify::new()),
            current_turn: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            state: std::sync::Mutex::new(StateTrack {
                state: TeamState {
                    team_id: team.team_id.clone(),
                    status: TeamStatus::Idle,
                    turn: 0,
                    active_member: None,
                    session_id: String::new(),
                    updated_at: None,
                },
                // 初始即视为「已到期」，首次状态更新立即落盘一次。
                last_flush: std::time::Instant::now()
                    .checked_sub(STATE_FLUSH_INTERVAL)
                    .unwrap_or_else(std::time::Instant::now),
            }),
        });

        // 团队公共工作空间：全体成员共享同一根，通过共享文件协作。
        // 按 workdir_mode 分流（workspace_root 即项目工作区本身，不建子目录）。
        let team_ws = runtime
            .store
            .ensure_team_workspace(&team.team_id, team.workdir_mode)
            .map_err(|e| format!("创建团队工作空间失败: {e}"))?;

        // 负责人自动选择：创建链路未显式指定负责人（is_leader 全 false）时，
        // LeaderDriven 模式下自动选第一个规划者（无则第一个成员）并回写
        // team.json——保证调度分支、成员简报与前端"负责人"展示一致。
        let mut team = team.clone();
        if team.coord_mode == CoordMode::LeaderDriven && team.members.iter().all(|m| !m.is_leader) {
            let leader_id = team
                .members
                .iter()
                .find(|m| m.role == MemberRole::Planner)
                .or_else(|| team.members.first())
                .map(|m| m.member_id.clone());
            if let Some(leader_id) = leader_id {
                if let Some(m) = team.members.iter_mut().find(|m| m.member_id == leader_id) {
                    m.is_leader = true;
                }
                if let Err(e) = runtime.store.save_team(&team) {
                    tracing::warn!(team = %team.team_id, error = %e, "回写自动选择的负责人失败");
                }
            }
        }

        // mention 定向启动：解析有效成员子集并落盘系统提示（先于首轮黑板重建，
        // 停止态落盘的任务消息与本提示首轮即对被启动成员可见）。None = 全员；
        // 提及无一命中花名册 → 回退全员并提示。
        let mut active_members: Option<Vec<String>> = None;
        if let Some(ids) = only {
            let matched: Vec<&TeamMember> = team
                .members
                .iter()
                .filter(|m| ids.contains(&m.member_id))
                .collect();
            if matched.is_empty() {
                runtime
                    .append_system_notice("mention 未识别，全员启动")
                    .await;
            } else {
                let names = matched
                    .iter()
                    .map(|m| m.name.as_str())
                    .collect::<Vec<_>>()
                    .join("、");
                runtime
                    .append_system_notice(&format!("本次定向启动：{names}（其余成员未参与本轮）"))
                    .await;
                active_members = Some(matched.into_iter().map(|m| m.member_id.clone()).collect());
            }
        }

        // 阶段四：按启动子集派生成员生命周期 phase——全量启动重置为 active（清除
        // 上次运行遗留的 inactive 标记），定向启动未入选成员标记 inactive。变更
        // 随会话身份回写一并持久化，使 team.json 与当前参与状态一致。
        let mut phase_dirty = false;
        for m in &mut team.members {
            let desired = match &active_members {
                Some(active) if !active.contains(&m.member_id) => MemberPhase::Inactive,
                _ => MemberPhase::Active,
            };
            if m.phase != desired {
                m.phase = desired;
                phase_dirty = true;
            }
        }
        // phase_dirty 与 roster_dirty 合并判定回写（见装配循环之后）。

        // 花名册摘要（分派校验 + 工具描述注入）：协作只能发生在团队成员之间。
        let roster: Vec<(String, String)> = team
            .members
            .iter()
            .map(|m| {
                (
                    m.member_id.clone(),
                    format!("{}（{}）：{}", m.name, m.role.as_str(), m.background),
                )
            })
            .collect();

        // 成员静态简报（身份/花名册/协作约定）：先于身份回写计算（需只读整队
        // 花名册），供句柄绑定与运行期每轮拼接动态状态快照。
        let briefings = team
            .members
            .iter()
            .map(|m| (m.member_id.clone(), member_briefing(&team, m)))
            .collect::<std::collections::HashMap<String, String>>();

        // 为每个参与成员构建 run 句柄（M10d-2：成员回合经 run_host 路径驱动；
        // 阶段四起装配逻辑抽取为 [`TeamRuntime::assemble_member`]，与运行中扩员共用）。
        let mut members = Vec::new();
        let mut roster_dirty = false;
        for member in &mut team.members {
            // phase=inactive（定向启动未入选）的成员跳过装配：不参与本轮调度；
            // 花名册/简报保持全量，运行中可被用户 @ 扩员加入（阶段四）。
            if member.phase == MemberPhase::Inactive {
                continue;
            }
            let session_before = member.session_id.clone();
            let briefing = briefings
                .get(&member.member_id)
                .cloned()
                .unwrap_or_default();
            let assembled = Self::assemble_member(
                &sessions,
                &runtime.partition,
                &runtime.store,
                &team.team_id,
                &team_ws,
                member,
                &roster,
                action_tx.clone(),
                message_tx.clone(),
                briefing,
            )
            .await
            .map_err(|e| format!("构建成员 run 句柄失败: {e}"))?;
            if member.session_id != session_before {
                roster_dirty = true;
            }
            members.push(assembled);
        }
        // 成员身份/参与状态变化时回写 team.json：会话 id 连续 + phase 与当前
        // 运行参与状态一致（旧数据 phase 缺省 active，无需迁移）。
        if roster_dirty || phase_dirty {
            if let Err(e) = runtime.store.save_team(&team) {
                tracing::warn!(team = %team.team_id, error = %e, "回写成员会话身份失败");
            }
        }
        let rt_mut = Arc::get_mut(&mut runtime).ok_or("runtime 已被共享")?;
        rt_mut.members = Arc::new(std::sync::RwLock::new(members));
        rt_mut.briefings = briefings;
        rt_mut.team_ws = team_ws;
        rt_mut.roster = roster;

        // 上帝视角干预通道。
        let (itx, irx) = mpsc::unbounded_channel();
        rt_mut.intervention_tx = Some(itx);

        // 用户消息泵（runtime 级常驻，与轮次解耦）：消息到达即
        // ① 以**用户成员身份**落团队消息流（`member_message`，与成员消息同构，
        //    黑板下一成员回合可见）；
        // ② 被提及的未参与成员入待扩员队列（轮间隙装配）；
        // ③ 向运行中成员投递**插话**（`[用户消息插话]` 前缀经 run_host 注入当前
        //    回合，引擎在迭代边界消费）——提及命中时仅投递给被提及成员，否则
        //    广播给全部运行中成员。
        // 常驻而非按轮 spawn：此前并行分支 `intervention_rx.take()` 取空 Option，
        // 第 2 轮起泵立即返回，干预被静默丢弃。
        let god_history = Arc::clone(&runtime.history);
        let god_admits = Arc::clone(&runtime.pending_admits);
        let god_turn = Arc::clone(&runtime.current_turn);
        let god_members = Arc::clone(&runtime.members);
        let god_sessions = Arc::clone(&runtime.sessions);
        let god_marks = Arc::clone(&runtime.view_marks);
        let god_tx = tx.clone();
        let god_team_id = team.team_id.clone();
        let god_span = tracing::info_span!("team.pump_interventions", team_id = %team.team_id);
        runtime.anchor.set_parent_of(&god_span);
        let god_fut = async move {
            let mut rx = irx;
            while let Some(g) = rx.recv().await {
                if !g.admit.is_empty() {
                    match god_admits.lock() {
                        Ok(mut q) => q.extend(g.admit),
                        Err(p) => p.into_inner().extend(g.admit),
                    }
                }
                // 落流并取本条 ts（插话投递后据此推进被投递成员水位：内容已直接
                // 进入其对话流，下一轮黑板无需重复呈现——未读水位天然去重）。
                let msg_ts = {
                    let mut h = god_history.lock().await;
                    let _ = h.append_user_message(&g.text, stamp_turn(&god_turn));
                    h.entries().last().map(|e| e.ts).unwrap_or(0)
                };
                // 实时广播用户消息（前端即时回显，与停止态 `team_user_message` 同构）。
                let _ = god_tx.send(SessionEvent::Notice {
                    uuid: ava_harness::transcript::next_uuid(),
                    kind: "team_user_message".into(),
                    text: serde_json::json!({
                        "team_id": god_team_id,
                        "text": g.text,
                        "sender_id": crate::agent_team::team_session::USER_MEMBER_ID,
                        "sender_name": crate::agent_team::team_session::USER_MEMBER_NAME,
                        "offline": false,
                    })
                    .to_string(),
                    usage: None,
                });
                // 运行中插话投递：句柄快照克隆后消费（不持锁跨 await）。
                let handles: Vec<(String, Arc<SessionRunHandle>)> = match god_members.read() {
                    Ok(g) => g.clone(),
                    Err(p) => p.into_inner().clone(),
                };
                let Ok(host) = god_sessions.run_host() else {
                    continue;
                };
                let text = format!("[用户消息插话]\n{}", g.text);
                for (member_id, handle) in handles {
                    if !g.targets.is_empty() && !g.targets.contains(&member_id) {
                        continue;
                    }
                    // 仅向**正在回合中**的成员插话：空闲成员不在此处拉起新 run
                    // （那会绕过调度器与轮预算），其未读消息在下次被调度时经黑板
                    // 消费（消息已落流，事实源不丢）。
                    if host.is_busy(&handle.session_id).is_none() {
                        continue;
                    }
                    let input = crate::session_run::RunInput {
                        content: vec![ava_providers::InputContentBlock::Text {
                            text: text.clone(),
                        }],
                        ..crate::session_run::RunInput::default()
                    };
                    match host.start_run(&handle.session_id, input).await {
                        Ok(crate::session_run::StartOutcome::Queued { .. }) => {
                            tracing::info!(member = %member_id, "用户消息已作为插话入队");
                            // 插话已进入该成员对话流 → 推进其未读水位，避免下一轮
                            // 黑板重复呈现同一条消息。
                            let mut marks = match god_marks.lock() {
                                Ok(g) => g,
                                Err(p) => p.into_inner(),
                            };
                            let entry = marks.entry(member_id.clone()).or_insert(0);
                            if msg_ts > *entry {
                                *entry = msg_ts;
                            }
                        }
                        Ok(_) => {}
                        Err(e) => {
                            tracing::warn!(member = %member_id, error = %e, "用户消息插话投递失败");
                        }
                    }
                }
            }
        };
        tokio::spawn(god_fut.instrument(god_span));

        // 团队动作泵：成员经团队工具产生的看板/共识变更动作 → 共享会话
        //（队友可感知，不依赖成员最终文本复述）；通道随成员引擎销毁自然关闭。
        let pump_history = Arc::clone(&runtime.history);
        let pump_names = runtime.member_names.clone();
        let pump_turn = Arc::clone(&runtime.current_turn);
        // team.action_pump 挂到团队编排 trace 根（span 启动前注入锚点）。
        let pump_span = tracing::info_span!("team.action_pump", team_id = %team.team_id);
        runtime.anchor.set_parent_of(&pump_span);
        let pump_fut = async move {
            while let Some((member_id, action)) = action_rx.recv().await {
                let name = pump_names
                    .get(&member_id)
                    .cloned()
                    .unwrap_or_else(|| member_id.clone());
                let mut h = pump_history.lock().await;
                let _ = h.append(
                    TeamSessionEntry::team_action(&member_id, &name, &action)
                        .with_turn(stamp_turn(&pump_turn)),
                );
            }
        };
        tokio::spawn(pump_fut.instrument(pump_span));

        // 定向消息泵：成员经 `TeamSendMessage` 发送的消息 → 协调日志（sender/target
        // 名称由调度器按花名册解析，工具只传 id）+ 实时广播（前端渲染 sender→target
        // 双徽标气泡；历史回读由投影还原同构形态）。通道随成员引擎销毁自然关闭。
        let msg_history = Arc::clone(&runtime.history);
        let msg_names = runtime.member_names.clone();
        let msg_turn = Arc::clone(&runtime.current_turn);
        let msg_tx = tx.clone();
        let msg_span = tracing::info_span!("team.message_pump", team_id = %team.team_id);
        runtime.anchor.set_parent_of(&msg_span);
        let msg_fut = async move {
            while let Some(msg) = message_rx.recv().await {
                let sender_name = msg_names
                    .get(&msg.sender_id)
                    .cloned()
                    .unwrap_or_else(|| msg.sender_id.clone());
                // 公共消息（target 缺省）：全员可见全文，落盘不带 target 字段。
                let target_name = msg
                    .target_id
                    .as_ref()
                    .map(|id| msg_names.get(id).cloned().unwrap_or_else(|| id.clone()));
                {
                    let mut h = msg_history.lock().await;
                    let _ = h.append(
                        TeamSessionEntry::member_message(
                            &msg.sender_id,
                            &sender_name,
                            msg.target_id.as_deref(),
                            target_name.as_deref(),
                            &msg.content,
                        )
                        .with_turn(stamp_turn(&msg_turn)),
                    );
                }
                let payload = serde_json::json!({
                    "sender_id": msg.sender_id,
                    "sender_name": sender_name,
                    "target_id": msg.target_id,
                    "target_name": target_name,
                    "content": msg.content,
                });
                let _ = msg_tx.send(SessionEvent::Notice {
                    uuid: ava_harness::transcript::next_uuid(),
                    kind: "team_direct_message".into(),
                    text: payload.to_string(),
                    usage: None,
                });
            }
        };
        tokio::spawn(msg_fut.instrument(msg_span));

        // 标记运行中。
        running.store(true, Ordering::SeqCst);
        runtime.update_state(TeamStatus::Running, 0, None);

        // 广播运行开始（定向启动时携带 active_members 子集，供前端侧栏灰态等）。
        let mut status_payload = serde_json::json!({
            "team_id": team.team_id,
            "status": "running",
        });
        if let Some(active) = &active_members {
            status_payload["active_members"] = serde_json::json!(active);
        }
        let _ = tx.send(SessionEvent::Notice {
            uuid: ava_harness::transcript::next_uuid(),
            kind: "TeamStatus".into(),
            text: status_payload.to_string(),
            usage: None,
        });

        // 驱动一轮协作（team 需 owned 可变拷贝供 'static 任务使用：运行中扩员
        // 在驱动循环内更新成员 phase 并回写 team.json）。
        let mut team_owned = team.clone();
        let rt = Arc::clone(&runtime);
        let history = Arc::clone(&runtime.history);
        // team.drive 挂到团队编排 trace 根（独立于任何会话 trace）。
        let drive_span = tracing::info_span!("team.drive", team_id = %team_owned.team_id);
        runtime.anchor.set_parent_of(&drive_span);
        let drive_fut = async move {
            rt.drive(&mut team_owned, history).await;
        };
        tokio::spawn(drive_fut.instrument(drive_span));

        Ok(runtime)
    }
}

impl TeamRuntime {
    /// 用户消息投递（运行中）：消息进团队消息流 + 向运行中成员插话。
    ///
    /// 阶段四起兼负**运行中动态扩员**的入口：解析文本中的 mention token，命中
    /// 花名册但未参与当前运行（未装配 run 句柄）的成员进入待扩员队列，由调度器
    /// 在轮间隙装配并加入后续轮转；命中已参与成员时作为**定向插话目标**（仅这些
    /// 成员收到插话），无有效提及则广播给全部运行中成员。
    pub(crate) fn send_intervention(&self, text: &str) -> Result<(), String> {
        let Some(tx) = &self.intervention_tx else {
            return Err("团队未运行".to_string());
        };
        let active = self.active_member_ids();
        let mentioned: Vec<String> = mention_ids(text)
            .into_iter()
            .filter(|id| self.member_names.contains_key(id))
            .collect();
        // 被提及 ∩ 花名册 ∩ 未参与 → 待扩员（去重；幂等性由 admit 装配兜底）。
        let admit: Vec<String> = mentioned
            .iter()
            .filter(|id| !active.contains(id))
            .cloned()
            .collect();
        // 被提及 ∩ 已参与 → 定向插话目标；无命中则广播（空 = 全员）。
        let targets: Vec<String> = mentioned
            .iter()
            .filter(|id| active.contains(id))
            .cloned()
            .collect();
        tx.send(GodInput {
            text: text.to_string(),
            admit,
            targets,
        })
        .map_err(|_| "干预通道已关闭".to_string())
    }
}

impl TeamRuntime {
    /// 成员未读水位（已消费条目的最大 ts；0 = 从未消费，全部未读）。
    pub(crate) fn view_mark(&self, member_id: &str) -> u64 {
        match self.view_marks.lock() {
            Ok(m) => m.get(member_id).copied().unwrap_or(0),
            Err(p) => p.into_inner().get(member_id).copied().unwrap_or(0),
        }
    }

    /// 推进成员未读水位到本轮黑板的最大 ts（该成员已消费这些条目）。
    pub(crate) fn advance_view_mark(&self, member_id: &str, board: &[(u64, BoardLine)]) {
        let Some(max_ts) = board.iter().map(|(ts, _)| *ts).max() else {
            return;
        };
        let mut guard = match self.view_marks.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let entry = guard.entry(member_id.to_string()).or_insert(0);
        if max_ts > *entry {
            *entry = max_ts;
        }
    }

    /// 被提及但尚未消费的成员 id（阶段 3 事件就绪信号）。
    ///
    /// 扫描协调日志中**晚于该成员未读水位**的 `member_message` 条目，解析 mention
    /// token 并对照花名册过滤。这些成员即使本轮无阶段动作也应就绪（回应提及）。
    pub(crate) fn pending_mentions(
        &self,
        team: &TeamDef,
        history: &Arc<tokio::sync::Mutex<TeamSession>>,
    ) -> Vec<String> {
        let entries = match history.try_lock() {
            Ok(h) => h.entries().to_vec(),
            // 锁被占用（并发写盘）：本轮不追加事件就绪信号，下轮再算。
            Err(_) => return Vec::new(),
        };
        let mut out: Vec<String> = Vec::new();
        for entry in &entries {
            if entry.kind != "member_message" {
                continue;
            }
            let mentioned = parse_mentions(&entry.text, &team.members);
            for (id, _) in mentioned {
                if out.contains(&id) {
                    continue;
                }
                // 该成员已消费此条（水位越过）→ 不再作为就绪信号。
                if entry.ts <= self.view_mark(&id) {
                    continue;
                }
                out.push(id);
            }
        }
        out
    }
}

impl TeamRuntime {
    /// 当前参与成员 id 快照（run 句柄装配顺序，即轮转顺序）。
    pub(crate) fn active_member_ids(&self) -> Vec<String> {
        self.active_handles()
            .into_iter()
            .map(|(id, _)| id)
            .collect()
    }
}

impl TeamRuntime {
    /// 当前参与成员句柄快照（克隆后消费，不持锁跨 await）。
    pub(crate) fn active_handles(&self) -> Vec<(String, Arc<SessionRunHandle>)> {
        match self.members.read() {
            Ok(g) => g.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

impl TeamRuntime {
    /// 团队状态快照 + 参与成员动态行（阶段四）。
    ///
    /// 定向启动/运行中扩员语义下，未装配成员对全员可见「未参与本轮」；扩员后
    /// 自然纳入参与名单。全员参与时不追加（保持原有快照形态）。
    ///
    /// 复用调用方已加载的任务板/共识快照，避免同一回合内重复读盘。
    pub(crate) fn status_with_participation_from(
        &self,
        team: &TeamDef,
        tasks: Option<&TeamTasks>,
        consensus: Option<&TeamConsensus>,
    ) -> String {
        let status = status_lines(tasks, consensus);
        match participation_line(team, &self.active_member_ids(), &self.member_names) {
            Some(line) => format!("{status}\n{line}"),
            None => status,
        }
    }
}

impl TeamRuntime {
    /// 轮间隙消费待扩员队列（阶段四）：逐个装配被提及的未参与成员。
    ///
    /// 在每轮结束/下一轮开始的间隙调用；并行模式轮内不装配（干预泵只入队），
    /// 保持轮次内黑板快照一致性语义。
    pub(crate) async fn process_pending_admits(&self, team: &mut TeamDef, turn: usize) {
        let ids: Vec<String> = match self.pending_admits.lock() {
            Ok(mut q) => std::mem::take(&mut *q),
            Err(p) => {
                let mut g = p.into_inner();
                std::mem::take(&mut *g)
            }
        };
        for id in ids {
            if let Err(e) = self.admit_member(team, &id, turn).await {
                tracing::warn!(team = %self.team_id, member = %id, error = %e, "运行中扩员失败");
            }
        }
    }
}

impl TeamRuntime {
    /// 运行中动态扩员（阶段四）：为未参与成员装配 run 句柄并加入后续轮转。
    ///
    /// 幂等（已装配直接返回）；成员 phase 置 active 并随会话身份回写 team.json；
    /// 系统提示进协调日志（黑板全员可见）+ 广播 `TeamStatus{active_members}`。
    pub(crate) async fn admit_member(
        &self,
        team: &mut TeamDef,
        member_id: &str,
        turn: usize,
    ) -> Result<(), String> {
        if self.active_member_ids().iter().any(|id| id == member_id) {
            return Ok(());
        }
        let Some(member) = team.members.iter_mut().find(|m| m.member_id == member_id) else {
            return Err("成员不在花名册".into());
        };
        let name = member.name.clone();
        let session_before = member.session_id.clone();
        member.phase = MemberPhase::Active;
        let briefing = self.briefings.get(member_id).cloned().unwrap_or_default();
        let (_, handle) = Self::assemble_member(
            &self.sessions,
            &self.partition,
            &self.store,
            &self.team_id,
            &self.team_ws,
            member,
            &self.roster,
            self.action_tx.clone(),
            self.message_tx.clone(),
            briefing,
        )
        .await?;
        if member.session_id != session_before {
            if let Err(e) = self.store.save_team(team) {
                tracing::warn!(team = %self.team_id, error = %e, "回写扩员成员身份失败");
            }
        }
        self.members
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((member_id.to_string(), handle));
        // 系统提示进协调日志：黑板全员可见新成员加入。
        self.append_system_notice(&format!("成员「{name}」已加入协作（运行中扩员）"))
            .await;
        tracing::info!(team = %self.team_id, member = %member_id, turn, "运行中扩员完成");
        self.broadcast_active_members(turn);
        Ok(())
    }
}

impl TeamRuntime {
    /// 广播当前参与成员集合（前端侧栏活跃态更新）。
    pub(crate) fn broadcast_active_members(&self, turn: usize) {
        let active = self.active_member_ids();
        let _ = self.tx.send(SessionEvent::Notice {
            uuid: ava_harness::transcript::next_uuid(),
            kind: "TeamStatus".into(),
            text: serde_json::json!({
                "team_id": self.team_id,
                "status": "running",
                "turn": turn,
                "active_members": active,
            })
            .to_string(),
            usage: None,
        });
    }
}

impl TeamRuntime {
    /// 落盘系统提示并实时广播（`team_system_notice`）。
    ///
    /// 系统提示是协调面事实（仅落盘 + 投影可回读），实时链路此前无广播，前端只能
    /// 在下次启动时靠一次性补拉对齐；此处统一「落盘 + 广播」避免补拉副作用。
    pub(crate) async fn append_system_notice(&self, text: &str) {
        {
            let mut h = self.history.lock().await;
            let _ = h.append_system(text, stamp_turn(&self.current_turn));
        }
        let _ = self.tx.send(SessionEvent::Notice {
            uuid: ava_harness::transcript::next_uuid(),
            kind: "team_system_notice".into(),
            text: serde_json::json!({
                "team_id": self.team_id,
                "text": text,
            })
            .to_string(),
            usage: None,
        });
    }
}

impl TeamRuntime {
    /// 运行结束信号（service 侧 `start` 后 spawn 等待，收尾时移除 runtime）。
    pub(crate) fn finished_signal(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.finished)
    }
}

impl TeamRuntime {
    /// 更新团队运行状态（内存态 + 节流落盘）。
    ///
    /// 状态变更频率高（每轮起始 + 每个成员回合），逐次写 `state.json` 会把同步
    /// 文件 I/O 压在成员回合链路上。此处先更新内存镜像，仅在距上次落盘超过
    /// [`STATE_FLUSH_INTERVAL`] 或进入终态（非 `Running`）时才写盘——终态必定
    /// 持久化，运行中最多每 500ms 合并一次。
    ///
    /// 列表索引（`teams.json`）不再同步状态：读路径（`list` / `list_paged` /
    /// `get`）已按 `state.json` 合并派生，避免每回合全量重写索引。
    pub(crate) fn update_state(
        &self,
        status: TeamStatus,
        turn: usize,
        active_member: Option<&str>,
    ) {
        let snapshot = {
            let mut track = match self.state.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            track.state.status = status;
            track.state.turn = turn;
            track.state.active_member = active_member.map(str::to_string);
            let due =
                status != TeamStatus::Running || track.last_flush.elapsed() >= STATE_FLUSH_INTERVAL;
            if due {
                track.last_flush = std::time::Instant::now();
                Some(track.state.clone())
            } else {
                None
            }
        };
        if let Some(state) = snapshot {
            let _ = self.store.save_state(&state);
        }
    }
}

impl TeamRuntime {
    /// 停止运行：置位停止标志，并协作式中断所有成员当前 LLM 回合（尽快退出）。
    pub(crate) fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        // M10d-2：经 run_host 协作中断成员活跃 run（无活跃 run 时为空操作）。
        if let Ok(host) = self.sessions.run_host() {
            let handles = self.active_handles();
            for (member_id, handle) in &handles {
                if host.cancel_run(&handle.session_id) {
                    tracing::info!(member = %member_id, "已请求中断成员 run");
                }
            }
        }
    }
}

impl TeamRuntime {
    /// 是否运行中。
    pub(crate) fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
}

mod assemble;
mod board;
mod drive;
mod event;
mod policy;

pub(crate) use board::mention_ids;
pub use board::parse_mentions;
pub(crate) use policy::{member_briefing, participation_line, status_lines};

/// 测试可见的内部项（`scheduler_tests` 经 `use super::*` 引用）。
#[cfg(test)]
pub(crate) use assemble::member_todo_file_stem;
#[cfg(test)]
pub(crate) use board::render_board;
#[cfg(test)]
pub(crate) use event::{compose_agent_prompt, member_turn_reminder_tip};
#[cfg(test)]
pub(crate) use policy::{
    is_flat_planner, member_input_from, phase_directive, phase_directive_summary, priority_wave,
    progress_fingerprint, ready_members, status_snapshot, turn_info_section, turn_policy,
    workspace_rules_section,
};

#[cfg(test)]
#[path = "scheduler_tests.rs"]
mod tests;
