//! `consensus` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn consensus() -> TeamConsensus {
    TeamConsensus {
        team_id: "team-1".into(),
        state: ConsensusState::NoDraft,
        draft: None,
        draft_author: None,
        conclusion: None,
        reviews: Vec::new(),
        updated_at: "".into(),
    }
}

fn members() -> Vec<String> {
    vec!["a".into(), "b".into(), "c".into()]
}

#[test]
fn submit_draft_enters_awaiting() {
    let mut c = consensus();
    submit_draft(&mut c, "a", "方案A", "t").unwrap();
    assert_eq!(c.state, ConsensusState::AwaitingReview);
    assert_eq!(c.draft_author.as_deref(), Some("a"));
    assert_eq!(c.draft.as_deref(), Some("方案A"));
}

#[test]
fn submit_draft_twice_rejected() {
    let mut c = consensus();
    submit_draft(&mut c, "a", "方案A", "t").unwrap();
    assert!(submit_draft(&mut c, "b", "方案B", "t").is_err());
}

#[test]
fn author_cannot_self_approve() {
    let mut c = consensus();
    submit_draft(&mut c, "a", "方案A", "t").unwrap();
    let err = submit_review(&mut c, "a", true, None, &members(), "t").unwrap_err();
    assert!(err.contains("生成者不能自证"));
    assert_eq!(c.state, ConsensusState::AwaitingReview);
}

#[test]
fn one_veto_fails() {
    let mut c = consensus();
    submit_draft(&mut c, "a", "方案A", "t").unwrap();
    submit_review(&mut c, "b", true, None, &members(), "t").unwrap();
    let state = submit_review(&mut c, "c", false, Some("不同意"), &members(), "t").unwrap();
    assert_eq!(state, ConsensusState::Failed);
}

#[test]
fn all_approve_enters_approved() {
    let mut c = consensus();
    submit_draft(&mut c, "a", "方案A", "t").unwrap();
    submit_review(&mut c, "b", true, None, &members(), "t").unwrap();
    let state = submit_review(&mut c, "c", true, None, &members(), "t").unwrap();
    assert_eq!(state, ConsensusState::Approved);
    // 提出者 a 不参与投票，b/c 两人同意即全员通过。
    assert_eq!(c.reviews.len(), 2);
}

#[test]
fn duplicate_review_overwrites() {
    let mut c = consensus();
    submit_draft(&mut c, "a", "方案A", "t").unwrap();
    submit_review(&mut c, "b", true, Some("同意"), &members(), "t").unwrap();
    // b 改投（覆盖旧意见），仍处 AwaitingReview。
    let state = submit_review(&mut c, "b", true, Some("改投同意"), &members(), "t").unwrap();
    assert_eq!(state, ConsensusState::AwaitingReview);
    assert_eq!(c.reviews.len(), 1);
    assert_eq!(c.reviews[0].comment.as_deref(), Some("改投同意"));
}

#[test]
fn conclude_requires_approved() {
    let mut c = consensus();
    assert!(conclude(&mut c, None, "t").is_err());
    submit_draft(&mut c, "a", "方案A", "t").unwrap();
    assert!(conclude(&mut c, None, "t").is_err());
    submit_review(&mut c, "b", true, None, &members(), "t").unwrap();
    submit_review(&mut c, "c", true, None, &members(), "t").unwrap();
    conclude(&mut c, Some("最终结论"), "t").unwrap();
    assert_eq!(c.state, ConsensusState::Concluded);
    assert_eq!(c.conclusion.as_deref(), Some("最终结论"));
}

#[test]
fn unknown_reviewer_rejected() {
    let mut c = consensus();
    submit_draft(&mut c, "a", "方案A", "t").unwrap();
    let err = submit_review(&mut c, "x", true, None, &members(), "t").unwrap_err();
    assert!(err.contains("未知成员"));
}

#[test]
fn inactive_members_do_not_block_approval() {
    // 定向启动：仅 a、b 参与（c 为 inactive，不投票）。参与集合只含 a/b，
    // b 同意即全员通过——若按全量花名册判定，c 永不投票会永久卡在 AwaitingReview。
    let mut c = consensus();
    submit_draft(&mut c, "a", "方案A", "t").unwrap();
    let active = vec!["a".to_string(), "b".to_string()];
    let state = submit_review(&mut c, "b", true, None, &active, "t").unwrap();
    assert_eq!(state, ConsensusState::Approved);
}
