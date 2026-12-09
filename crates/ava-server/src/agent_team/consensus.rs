//! 团队共识机制（阶段 D）。
//!
//! 共识状态机：`NoDraft → AwaitingReview → Approved → Concluded/Failed`。
//!
//! 关键约束（身份强制，防伪造）：
//! - **生成者不能自证共识**：草案提出者不能对自己提出的草案投「同意」票。
//! - **审核者不能审自己**：同一成员不能既是提出者又是唯一审核者（由状态机保证
//!   提出者不参与投票）。
//! - 审核意见由调度器/工具**注入成员身份**（`reviewer` 由调用方传入，非模型自报），
//!   状态机在代码层二次校验，杜绝成员伪造他人意见。
//!
//! 本模块为**纯逻辑**（无 IO），状态迁移由 `consensus_*` 工具调用，便于单测。
//! 落盘由调用方（工具）经 `AgentTeamStore` 完成。

use super::model::{ConsensusReview, ConsensusState, TeamConsensus};

/// 提交共识草案。
///
/// - 仅 `NoDraft` 状态可提交；已存在草案时返回错误。
/// - 记录 `draft_author`（提出者成员 id），进入 `AwaitingReview`。
pub fn submit_draft(
    consensus: &mut TeamConsensus,
    author: &str,
    draft: &str,
    now: &str,
) -> Result<(), String> {
    if consensus.state != ConsensusState::NoDraft {
        return Err(format!(
            "共识当前处于 {:?}，无法提交新草案",
            consensus.state
        ));
    }
    let draft = draft.trim();
    if draft.is_empty() {
        return Err("共识草案不能为空".into());
    }
    consensus.draft = Some(draft.to_string());
    consensus.draft_author = Some(author.to_string());
    consensus.reviews = Vec::new();
    consensus.conclusion = None;
    consensus.state = ConsensusState::AwaitingReview;
    consensus.updated_at = now.to_string();
    Ok(())
}

/// 审核共识草案。
///
/// - 仅 `AwaitingReview` 状态可审核。
/// - **身份强制**：`reviewer` 不能是草案提出者（生成者不能自证共识）。
/// - `reviewer` 不能重复投票（同一成员只记一次意见，覆盖旧意见）。
/// - 所有非提出者成员均同意后进入 `Approved`；任一成员否决则进入 `Failed`。
///
/// `member_ids` 为团队全部成员 id（不含提出者），用于判定是否全员通过。
pub fn submit_review(
    consensus: &mut TeamConsensus,
    reviewer: &str,
    approve: bool,
    comment: Option<&str>,
    member_ids: &[String],
    now: &str,
) -> Result<ConsensusState, String> {
    if consensus.state != ConsensusState::AwaitingReview {
        return Err(format!("共识当前处于 {:?}，无法审核", consensus.state));
    }
    let author = consensus.draft_author.as_deref().unwrap_or_default();
    if reviewer == author {
        return Err("生成者不能自证共识：草案提出者不能审核自己的草案".into());
    }
    // 审核者必须是团队一员。
    if !member_ids.iter().any(|m| m == reviewer) {
        return Err(format!("未知成员 {reviewer}，无法参与审核"));
    }
    // 去重：同一成员只保留一条意见（覆盖旧意见）。
    consensus.reviews.retain(|r| r.reviewer != reviewer);
    consensus.reviews.push(ConsensusReview {
        reviewer: reviewer.to_string(),
        approve,
        comment: comment.map(str::to_string),
        at: now.to_string(),
    });

    // 全员同意（除提出者外所有参与成员都投了同意票）→ Approved；任一否决 → Failed。
    let non_author: Vec<&String> = member_ids.iter().filter(|m| *m != author).collect();
    let all_approved = !non_author.is_empty()
        && non_author.iter().all(|m| {
            consensus
                .reviews
                .iter()
                .any(|r| &r.reviewer == *m && r.approve)
        });
    let any_rejected = consensus.reviews.iter().any(|r| !r.approve);

    let next = if any_rejected {
        ConsensusState::Failed
    } else if all_approved {
        ConsensusState::Approved
    } else {
        ConsensusState::AwaitingReview
    };
    consensus.state = next;
    consensus.updated_at = now.to_string();
    Ok(next)
}

/// 定稿共识（进入 `Concluded`，写入最终结论）。
///
/// - 仅 `Approved` 状态可定稿（已达成共识）。
/// - `conclusion` 缺省时沿用草案文本。
pub fn conclude(
    consensus: &mut TeamConsensus,
    conclusion: Option<&str>,
    now: &str,
) -> Result<(), String> {
    if consensus.state != ConsensusState::Approved {
        return Err(format!(
            "共识当前处于 {:?}，无法定稿（需先达成共识）",
            consensus.state
        ));
    }
    let conclusion = conclusion
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| consensus.draft.clone())
        .unwrap_or_default();
    consensus.conclusion = Some(conclusion);
    consensus.state = ConsensusState::Concluded;
    consensus.updated_at = now.to_string();
    Ok(())
}

#[cfg(test)]
#[path = "consensus_tests.rs"]
mod tests;
