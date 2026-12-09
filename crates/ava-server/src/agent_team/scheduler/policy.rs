//! 调度策略：轮计划、阶段化指令、成员简报与状态快照（纯函数，可测）。

use crate::agent_team::model::{
    ConsensusState, CoordMode, MemberRole, ReviewStatus, TeamConsensus, TeamDef, TeamMember,
    TeamMode, TeamTask, TeamTaskStatus, TeamTasks,
};
#[cfg(test)]
use crate::agent_team::store::AgentTeamStore;

/// 形态策略：把 `TeamMode` 的差异表达为「指令模板 + 共识协议」两类数据，
/// 而不是散落在调度分支里的 `if mode == ...`。
///
/// `directive_prefix` 逐轮拼在阶段化指令之前（形态工作方式），
/// `consensus_protocol` 在推动共识时给出该形态的判断标准。
pub(crate) struct TurnPolicy {
    /// 形态工作方式（每轮调度指令前置）。
    pub(crate) directive_prefix: &'static str,
    /// 共识达成标准（推动提交/审核草案时追加）。
    pub(crate) consensus_protocol: &'static str,
}

/// `TeamMode → TurnPolicy` 查表（纯函数）。
///
/// 五种形态共用同一套阶段机（写计划→建任务→执行→审核→共识），差异体现在：
/// - 发散型（头脑风暴）要求候选清单与合并归类，不急于收敛；
/// - 对抗型（辩论）要求明确立场并针对对方论点回应；
/// - 引导型（苏格拉底）要求提问与追问，而非直接给结论；
/// - 议事型（会议）要求主持人控制议程、产出决议与行动项；
/// - 执行型（协作）要求分工到人、按任务板交付。
pub(crate) fn turn_policy(mode: TeamMode) -> TurnPolicy {
    match mode {
        TeamMode::Brainstorm => TurnPolicy {
            directive_prefix: "【形态要求·头脑风暴】优先发散：针对主题提出尽可能不同的候选想法（可跨领域类比），避免过早评判或收敛；他人已提出的想法不要重复，可在其上组合演进。",
            consensus_protocol: "共识标准：候选清单已充分覆盖，且已按可行性/价值归并出优先级排序，而非简单罗列。",
        },
        TeamMode::Debate => TurnPolicy {
            directive_prefix: "【形态要求·结构化辩论】保持并明确你的立场：先声明观点，再给出理由与证据；必须正面回应与你相反的论点，不要含糊折中。",
            consensus_protocol: "共识标准：正反双方论点均已充分交锋，结论需给出仲裁意见与成立条件，而非各说各话。",
        },
        TeamMode::Socratic => TurnPolicy {
            directive_prefix: "【形态要求·苏格拉底教学】以提问推进：先追问对方假设与依据，再用反例或边界情形检验结论；不要直接抛出最终答案，引导对方自行修正。",
            consensus_protocol: "共识标准：核心洞察已通过连续追问被澄清，且已说明该洞察成立的前提与边界。",
        },
        TeamMode::Meeting => TurnPolicy {
            directive_prefix: "【形态要求·模拟会议】围绕议程发言：先对齐当前议题，再陈述你的意见与依据；主持人负责控制议题推进与收敛，避免跑题。",
            consensus_protocol: "共识标准：每个议题都有明确决议（通过/搁置/待补充），并列出责任人与行动项。",
        },
        TeamMode::Collaboration => TurnPolicy {
            directive_prefix: "【形态要求·多智能体协作】聚焦分工交付：明确你负责的可交付成果及其验收标准，产出落到团队工作空间文件并用 Present 宣告，与上下游成员对齐接口。",
            consensus_protocol: "共识标准：各任务交付物齐备且通过审核，结论需汇总成果与遗留风险。",
        },
    }
}

/// 就绪集：本轮「有事可做」的活动成员。
///
/// 并行与串行不由配置决定，而是由就绪人数自然涌现：
/// - 就绪 ≥ 2 → 并行驱动；= 1 → 串行驱动；= 0 → 收敛（无进展）。
///
/// 判定依据是 [`phase_directive`] 是否给出明确阶段动作；纯等待态（等他人审核、
/// 已投票完毕、共识已定稿）返回 `None`，不计入就绪集。
///
/// **事件就绪信号**（阶段 3）：`mentioned` 为「被提及但尚未消费」的成员 id——
/// 用户/成员消息 @ 了某人而该成员本轮无阶段动作时，仍应就绪（回应提及）。事件
/// 信号只**追加**就绪成员，不绕过调度器与轮预算。
pub(crate) fn ready_members(
    team: &TeamDef,
    active: &[String],
    tasks: Option<&TeamTasks>,
    consensus: Option<&TeamConsensus>,
    mentioned: &[String],
) -> Vec<String> {
    active
        .iter()
        .filter(|id| {
            phase_directive(team, id, tasks, consensus).is_some() || mentioned.contains(id)
        })
        .cloned()
        .collect()
}

/// 本轮推进波次：在就绪集上叠加协调模式的**优先级约束**。
///
/// `LeaderDriven` 下负责人就绪时先推进负责人（规划/分派/验收必须先于执行），
/// 其余成员顺延到下一轮自然就绪；扁平模式无此约束，就绪集即波次。
pub(crate) fn priority_wave(team: &TeamDef, ready: &[String]) -> Vec<String> {
    if team.coord_mode != CoordMode::LeaderDriven {
        return ready.to_vec();
    }
    let leader = ready.iter().find(|id| {
        team.members
            .iter()
            .any(|m| m.member_id == **id && m.is_leader)
    });
    match leader {
        Some(id) => vec![id.clone()],
        None => ready.to_vec(),
    }
}

/// 本轮进展指纹：任务板（条目数 + 各任务 revision/状态/审核）+ 共识状态 +
/// 协调日志条目数。
///
/// 连续两轮指纹相同即判定「无进展」（成员原地打转 / 全员空跑），触发收敛退出；
/// 这是事件驱动调度取代纯轮询的关键判据。
pub(crate) fn progress_fingerprint(
    tasks: Option<&TeamTasks>,
    consensus: Option<&TeamConsensus>,
    entries: usize,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    entries.hash(&mut hasher);
    match tasks {
        Some(tasks) => {
            tasks.tasks.len().hash(&mut hasher);
            tasks.plan.hash(&mut hasher);
            for t in &tasks.tasks {
                t.revision.hash(&mut hasher);
                t.status.hash(&mut hasher);
                t.review_status.hash(&mut hasher);
                t.assignee.hash(&mut hasher);
            }
        }
        None => 0u8.hash(&mut hasher),
    }
    consensus_state_tag(consensus).hash(&mut hasher);
    consensus
        .map(|c| c.reviews.len())
        .unwrap_or_default()
        .hash(&mut hasher);
    hasher.finish()
}

/// 共识状态标签（指纹用；无共识视同 `NoDraft`）。
fn consensus_state_tag(consensus: Option<&TeamConsensus>) -> u8 {
    match consensus.map(|c| c.state) {
        None | Some(ConsensusState::NoDraft) => 0,
        Some(ConsensusState::AwaitingReview) => 1,
        Some(ConsensusState::Approved) => 2,
        Some(ConsensusState::Concluded) => 3,
        Some(ConsensusState::Failed) => 4,
    }
}

/// 由既有快照构造成员输入：视角化历史 + 阶段化调度指令。
///
/// 并行分支用（两阶段）：历史/任务板/共识快照在 spawn 前定格后，再为全部
/// 成员构造输入，保证轮次内一致性。
pub(crate) fn member_input_from(
    team: &TeamDef,
    member_id: &str,
    base_input: &str,
    tasks: Option<&TeamTasks>,
    consensus: Option<&TeamConsensus>,
) -> String {
    let mut out = base_input.to_string();
    if let Some(directive) = phase_directive(team, member_id, tasks, consensus) {
        out.push_str(&format!("\n[调度指令]\n{directive}"));
    }
    out
}

/// 阶段化调度指令：基于任务板/共识状态生成该成员下一步该做什么（纯函数，可测）。
///
/// 这是团队程序化编排的核心：每轮为成员给出明确的阶段行动（写计划→建任务→
/// 执行→审核→共识），取代早期"继续讨论"式的笼统输入；成员不在花名册或无
/// 状态可依时返回 `None`（退化为按视角化历史自由协作）。
pub(crate) fn phase_directive(
    team: &TeamDef,
    member_id: &str,
    tasks: Option<&TeamTasks>,
    consensus: Option<&TeamConsensus>,
) -> Option<String> {
    let directive = phase_directive_base(team, member_id, tasks, consensus)?;
    let policy = turn_policy(team.mode);
    // 形态工作方式逐轮前置；涉及共识动作时追加该形态的达成标准。
    let mut out = String::with_capacity(directive.len() + 256);
    out.push_str(policy.directive_prefix);
    out.push('\n');
    out.push_str(&directive);
    if directive.contains("ConsensusDraftWrite")
        || directive.contains("ConsensusReview")
        || directive.contains("ConsensusConclude")
    {
        out.push('\n');
        out.push_str(policy.consensus_protocol);
    }
    Some(out)
}

/// 阶段化调度指令（形态无关的阶段机），由 [`phase_directive`] 叠加形态策略。
fn phase_directive_base(
    team: &TeamDef,
    member_id: &str,
    tasks: Option<&TeamTasks>,
    consensus: Option<&TeamConsensus>,
) -> Option<String> {
    let member = team.members.iter().find(|m| m.member_id == member_id)?;
    let is_leader = member.is_leader;
    // 建板职责：负责人调度下由负责人承担；扁平模式无负责人，退化为「首个规划者
    // （无则首个成员）」承担——否则无人被要求写计划/建任务，任务板永远为空。
    let is_planner =
        is_leader || (team.coord_mode == CoordMode::Flat && is_flat_planner(team, member_id));

    // 共识状态优先：定稿/失败/待审/已批直接决定本轮动作。
    // 等待态一律返回 `None`——该成员本轮无事可做，不计入就绪集（并行/串行
    // 由此自然涌现，而不是由配置指定）。
    if let Some(consensus) = consensus {
        match consensus.state {
            ConsensusState::Concluded => return None,
            ConsensusState::Failed => {
                let author = consensus.draft_author.as_deref();
                if author == Some(member_id) || (author.is_none() && is_planner) {
                    return Some(
                        "上一轮共识审核未通过。请结合审核意见修正方案，并用 ConsensusDraftWrite 重新提交草案。"
                            .into(),
                    );
                }
                return None;
            }
            ConsensusState::AwaitingReview => {
                let author = consensus.draft_author.as_deref();
                if author == Some(member_id)
                    || consensus
                        .reviews
                        .iter()
                        .any(|r| r.reviewer.as_str() == member_id)
                {
                    return None;
                }
                return Some(
                    "存在待审核的共识草案。请先用 ConsensusRead 阅读草案，再用 ConsensusReview 投票（同意/反对，可附意见）。"
                        .into(),
                );
            }
            ConsensusState::Approved => {
                let author = consensus.draft_author.as_deref();
                if author == Some(member_id) || (author.is_none() && is_planner) {
                    return Some(
                        "共识已达成。请用 ConsensusConclude 宣告定稿（可给出最终结论文本），完成团队收尾。"
                            .into(),
                    );
                }
                return None;
            }
            ConsensusState::NoDraft => {}
        }
    }

    // 任务板尚未建立：规划者先写计划建任务，其余成员先给建议。
    let Some(tasks) = tasks else {
        return Some(if is_planner {
            "任务板尚为空。请先用 TeamTaskPlanWrite 写入团队执行计划，再用 TeamTaskCreate 将计划拆解为具体任务并指派给花名册内的成员（assignee 必须是团队成员）。"
                .to_string()
        } else {
            "任务板尚为空。请围绕团队主题简要给出你负责领域的产出思路与任务建议，供规划者拆解分派（不要替他人分派任务）。"
                .to_string()
        });
    };

    // 任务板存在但还没有具体任务项（规划者可能只写了计划）：推动拆解。
    if tasks.tasks.is_empty() {
        return Some(if is_planner {
            "任务看板还没有具体任务。请用 TeamTaskCreate 将计划拆解为具体任务并指派给花名册内的成员。"
                .to_string()
        } else {
            "任务看板还没有具体任务。请围绕团队主题给出你负责领域的任务建议，供规划者拆解分派。"
                .to_string()
        });
    }

    // 1. 待我审核的已完成任务优先处理。
    let to_review: Vec<&TeamTask> = tasks
        .tasks
        .iter()
        .filter(|t| {
            t.status == TeamTaskStatus::Done
                && t.review_status == Some(ReviewStatus::Pending)
                && t.reviewer.as_deref() == Some(member_id)
        })
        .collect();
    if !to_review.is_empty() {
        let titles = task_titles(&to_review);
        return Some(format!(
            "有任务等待你审核：{titles}。请核对交付物后用 TeamTaskReview 给出结论（通过/需返工）。"
        ));
    }

    // 2. 我名下待推进的任务。
    let mine: Vec<&TeamTask> = tasks
        .tasks
        .iter()
        .filter(|t| {
            t.assignee == member_id
                && matches!(t.status, TeamTaskStatus::Todo | TeamTaskStatus::InProgress)
        })
        .collect();
    if !mine.is_empty() {
        let titles = task_titles(&mine);
        return Some(format!(
            "你名下有待推进的任务：{titles}。请用 TeamTaskClaim 认领后推进，完成后用 TeamTaskUpdate 更新状态为已完成并填写交付物摘要，交由审核人验收。"
        ));
    }

    // 3. 尚无人负责的任务。
    let unassigned: Vec<&TeamTask> = tasks
        .tasks
        .iter()
        .filter(|t| t.assignee.trim().is_empty() && t.status == TeamTaskStatus::Todo)
        .collect();
    if !unassigned.is_empty() {
        let titles = task_titles(&unassigned);
        return Some(if is_planner {
            format!("以下任务尚未指派：{titles}。请明确指派给合适的花名册成员（TeamTaskUpdate 指定 assignee）。")
        } else {
            format!(
                "以下任务尚未指派：{titles}。若属于你的职责范围，请用 TeamTaskClaim 认领后推进。"
            )
        });
    }

    // 4. 任务全部完成 → 由建板责任人推进共识草案（其余成员本轮无事可做）。
    if tasks.tasks.iter().all(|t| t.status == TeamTaskStatus::Done) {
        if is_planner {
            return Some(
                "看板任务已全部完成。请基于各任务交付物提交共识草案（ConsensusDraftWrite），推动团队达成共识。"
                    .into(),
            );
        }
        return None;
    }

    // 5. 无匹配阶段：本轮无事可做（不计入就绪集，避免空转轮）。
    None
}

/// 扁平模式的建板责任人：首个规划者（无则首个成员）。
///
/// 扁平模式没有 `is_leader`，若无人承担「写计划 / 建任务」，任务板永远为空、
/// 调度指令永远停在「请给出建议」。此处以确定性规则指定唯一责任人（纯函数）。
pub(crate) fn is_flat_planner(team: &TeamDef, member_id: &str) -> bool {
    let planner = team
        .members
        .iter()
        .find(|m| m.role == MemberRole::Planner)
        .or_else(|| team.members.first());
    planner.is_some_and(|m| m.member_id == member_id)
}

/// 任务标题列表（"「A」「B」"形式，调度指令用）。
pub(crate) fn task_titles(tasks: &[&TeamTask]) -> String {
    tasks
        .iter()
        .map(|t| format!("「{}」", t.title))
        .collect::<Vec<_>>()
        .join("、")
}

/// 阶段化调度指令摘要（轮次信息系统提示用）：取形态无关的阶段动作首句并截断，
/// 让成员在系统提示层就知道「本轮为什么被调度」，无需读完整指令。
pub(crate) fn phase_directive_summary(
    team: &TeamDef,
    member_id: &str,
    tasks: Option<&TeamTasks>,
    consensus: Option<&TeamConsensus>,
) -> Option<String> {
    let base = phase_directive_base(team, member_id, tasks, consensus)?;
    let first = base.lines().next().unwrap_or("").trim();
    let brief: String = first.chars().take(80).collect();
    Some(if brief.len() < first.len() {
        format!("{brief}…")
    } else {
        brief
    })
}

/// 轮次信息系统提示节（每轮注入，纯函数可测）。
///
/// 让成员每轮都感知轮次预算与本轮调度原因，与长回合超时提示形成预算管理闭环。
/// `turn` 按每次启动归零（每次 start 是一份新预算）。
pub(crate) fn turn_info_section(
    turn: usize,
    max_turns: usize,
    directive_summary: Option<&str>,
) -> String {
    let remaining = max_turns.saturating_sub(turn);
    let mut out =
        format!("## 轮次信息\n当前第 {turn} 轮 / 上限 {max_turns} 轮，剩余 {remaining} 轮。");
    if let Some(summary) = directive_summary.filter(|s| !s.trim().is_empty()) {
        out.push_str(&format!("\n本轮调度原因：{summary}"));
    }
    out
}

/// 协作纪律系统提示节（每轮重申，纯函数可测）。
///
/// 发布纪律是群聊模型的核心约束：`TeamSendMessage` 是唯一对外出口，收尾文本
/// 不进团队消息流（无兜底，靠提示词纪律保证）。
pub(crate) fn discipline_section() -> String {
    "## 协作纪律\n\
     - TeamSendMessage 是你唯一的对外发布出口：阶段性成果、需要他人回应、定稿宣告必须发布；\
     你的收尾文本不会进入团队消息流，队友看不到。\n\
     - 产出文件写入团队工作空间后，用 Present 宣告核心交付物（每次 1-4 个）：\
     宣告会进入团队消息流与黑板，队友与负责人据此协作汇总；不宣告的文件队友看不到。\n\
     - 运行中收到 [用户消息插话] 时，应优先回应或在后续发布中体现。"
        .to_string()
}

/// 团队工作空间文档规则系统提示节（静态简报的一部分，纯函数可测）。
///
/// 对齐仓库文档规范的精神（统一落盘位置 + 头部元信息），按团队协作场景
/// 简化为四目录语义 + Markdown 头部纪律；由 [`ensure_team_workspace`] 保证
/// 目录真实存在，成员按语义落盘。
pub(crate) fn workspace_rules_section() -> String {
    "## 团队工作空间文档规则\n\
     全体成员共用一个团队工作空间，文件按以下目录纪律落盘：\n\
     - 根目录：**正式交付物**（定稿、终版文档）。只有完成审校的终版才放根目录；\
     Present 只宣告根目录的终版文件。\n\
     - data/：输入素材与参考资料（任务背景、收集的数据、引用来源），写入后供队友查阅。\n\
     - artifacts/：草稿与中间产物，文件名带版本号（如 draft-improvement-v0.1.md）；\
     定稿后将终版移入根目录再 Present。\n\
     - logs/：过程与工作日志（可选），放不影响协作的记录性内容。\n\
     - .todos/：系统管理的成员待办（按成员隔离），勿手动编辑。\n\
     Markdown 文档纪律：\n\
     - 文档头部必须有 YAML frontmatter（--- 包裹）：title（标题）、author（你的成员名）、\
     date（YYYY-MM-DD）、turn（撰写轮次，如 turn: 2）。\n\
     - 文件名用小写 kebab-case（如 ux-input-r1.md）；正文使用中文，结论先行。"
        .to_string()
}

/// 成员静态简报（系统提示词 team_context 分节第一部分）。
///
/// 包含：成员身份（显示名/id/角色/背景/是否负责人）、团队花名册（全员 id +
/// 角色 + 背景）、协作约定（程序化调度、无人值守、禁止委派外部智能体）、
/// 工作空间文档规则（目录语义 + Markdown 头部纪律）。
/// 动态状态快照由 [`status_snapshot`] 提供，二者每轮拼接注入。
pub(crate) fn member_briefing(team: &TeamDef, member: &TeamMember) -> String {
    let roster = team
        .members
        .iter()
        .map(|m| {
            let id = m.member_id.as_str();
            let name = m.name.as_str();
            let role = m.role.as_str();
            let bg = m.background.trim();
            if bg.is_empty() {
                format!("- {name}（id: {id}，角色 {role}）")
            } else {
                format!("- {name}（id: {id}，角色 {role}）：{bg}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let leader_line = if member.is_leader {
        "你是本团队负责人，负责制定计划、分派任务与验收。"
    } else {
        ""
    };
    let name = member.name.as_str();
    let member_id = member.member_id.as_str();
    let role = member.role.as_str();
    let background = member.background.trim();
    let team_name = team.name.as_str();
    let topic = team.topic.as_str();
    format!(
        "## 你的团队身份\n你是智能体团队「{team_name}」的成员「{name}」（id: {member_id}），角色：{role}。{leader_line}\n你的背景：{background}\n团队主题：{topic}\n\n## 团队花名册\n{roster}\n\n## 协作约定\n- 你身处一个程序化调度的多智能体团队：按每轮输入中的[调度指令]推进当前阶段；任务/共识状态以团队工具（TeamTask*/Consensus*）读写的结果为准。\n- 团队消息流是群聊：人类用户与所有智能体成员都是团队成员，公共对话面板呈现各自发布的消息；你的执行与思考是私有的，只有经 TeamSendMessage 发布的内容才进入团队消息流。\n- 协作只发生在花名册成员之间：分派、认领、审核、共识投票均面向花名册成员；不要尝试委派团队之外的智能体或用户。\n- **TeamSendMessage 是你唯一的对外发布出口**：阶段性成果、需要他人回应、定稿宣告必须发布；你的收尾文本不会进入团队消息流，队友看不到。\n- 公共消息（省略 target_member_id）全员下一轮可见全文，是团队消息流的主要通道；定向消息（指定 target_member_id）仅用于**需要特定成员采取行动**的场景（派活、要数据、确认交接、验收口径对齐）。\n- 每轮输入只重放**最近窗口**的团队消息；需要回查更早的历史时用 TeamMessageRead 检索（可按 member_id 只看某成员发的、按 since_turn 只看某轮之后、按 limit 控制条数）。\n- 团队运行无人值守：不要向用户提问（不会得到回答），也不要等待外部输入；基于共享工作空间文件与任务看板自主推进。运行中若收到 [用户消息插话]，应优先回应或在后续发布中体现。\n- 你的 TodoWrite 待办落在团队工作空间内且按成员隔离。\n\
- 核心交付物写入团队工作空间后，用 Present 工具宣告（每次 1-4 个文件）：宣告会进入团队消息流与黑板，队友与用户可见，负责人收尾时据此汇总；不宣告的文件队友看不到。\n\
- 产出与汇报使用中文，正文简洁、结论明确。\n\n{workspace_rules}",
        workspace_rules = workspace_rules_section()
    )
}

/// 团队状态快照（动态注入成员系统提示词）：任务计数 + 计划摘要 + 共识状态。
///
/// 与静态简报（[`member_briefing`]）拼接后作为 uncached 分节每轮重算。
/// 运行期调用方已持有任务板/共识快照，直接用 [`status_lines`]；本函数仅供测试。
#[cfg(test)]
pub(crate) fn status_snapshot(store: &AgentTeamStore, team_id: &str) -> String {
    let tasks = store.load_tasks(team_id).ok();
    let consensus = store.load_consensus(team_id).ok();
    status_lines(tasks.as_ref(), consensus.as_ref())
}

/// 由已加载的任务板/共识快照渲染状态文本（纯函数，可测）。
///
/// 供调用方复用同一次读取的结果（同一成员回合既要拼简报又要拼调度指令），
/// 避免重复读盘；`None` 表示读取失败或不存在。
pub(crate) fn status_lines(tasks: Option<&TeamTasks>, consensus: Option<&TeamConsensus>) -> String {
    let mut lines = Vec::new();
    match tasks {
        Some(tasks) => {
            let (todo, doing, done) =
                tasks
                    .tasks
                    .iter()
                    .fold((0usize, 0, 0), |(a, b, c), t| match t.status {
                        TeamTaskStatus::Todo => (a + 1, b, c),
                        TeamTaskStatus::InProgress => (a, b + 1, c),
                        TeamTaskStatus::Done => (a, b, c + 1),
                    });
            lines.push(format!(
                "任务板：共 {} 项（待办 {todo} / 进行中 {doing} / 已完成 {done}）",
                tasks.tasks.len()
            ));
            if let Some(plan) = tasks
                .plan
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
            {
                let brief: String = plan.chars().take(160).collect();
                lines.push(format!("执行计划摘要：{brief}"));
            }
        }
        None => lines.push("任务板：尚未建立。".into()),
    }
    match consensus {
        Some(consensus) => lines.push(format!("共识状态：{}", consensus_label(consensus.state))),
        None => lines.push("共识状态：尚无草案。".into()),
    }
    lines.join("\n")
}

/// 共识状态中文标签（快照与指令用）。
pub(crate) fn consensus_label(state: ConsensusState) -> &'static str {
    match state {
        ConsensusState::NoDraft => "尚无草案",
        ConsensusState::AwaitingReview => "草案待审核",
        ConsensusState::Approved => "已达成共识，待定稿",
        ConsensusState::Concluded => "已定稿",
        ConsensusState::Failed => "审核未通过，需修正",
    }
}

/// 参与成员动态行（纯函数，可测）：全员参与返回 `None`（保持原快照形态）；
/// 存在未参与成员时返回「本轮参与成员：…；未参与本轮：…」一行（参与名单按
/// 装配顺序即轮转顺序，未参与按花名册顺序；id 经 names 映射为显示名）。
pub(crate) fn participation_line(
    team: &TeamDef,
    active_ids: &[String],
    names: &std::collections::HashMap<String, String>,
) -> Option<String> {
    let inactive: Vec<&TeamMember> = team
        .members
        .iter()
        .filter(|m| !active_ids.contains(&m.member_id))
        .collect();
    if inactive.is_empty() {
        return None;
    }
    let joined = active_ids
        .iter()
        .map(|id| name_or_id(names, id))
        .collect::<Vec<_>>()
        .join("、");
    let absent = inactive
        .iter()
        .map(|m| name_or_id(names, &m.member_id))
        .collect::<Vec<_>>()
        .join("、");
    Some(format!("本轮参与成员：{joined}；未参与本轮：{absent}"))
}

/// id 映射显示名，未知 id 回退为 id 本身（统一生命周期，闭包无法表达）。
pub(crate) fn name_or_id<'a>(
    names: &'a std::collections::HashMap<String, String>,
    id: &'a str,
) -> &'a str {
    names.get(id).map_or(id, String::as_str)
}
