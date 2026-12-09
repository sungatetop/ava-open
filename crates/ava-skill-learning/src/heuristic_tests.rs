//! `heuristic` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::types::SkillObservation;

fn obs(event: ObservationEvent, text: Option<&str>, tool: Option<&str>) -> SkillObservation {
    SkillObservation {
        id: format!("o-{}", std::process::id()),
        timestamp: "2026-01-01T00:00:00Z".into(),
        event,
        session_id: "s1".into(),
        project_id: "p1".into(),
        project_name: "P".into(),
        cwd: "/tmp".into(),
        tool_name: tool.map(std::string::ToString::to_string),
        tool_input: None,
        tool_output: None,
        message_text: text.map(std::string::ToString::to_string),
        outcome: None,
        source: None,
        turn: None,
        content_hash: None,
    }
}

#[test]
fn user_correction_extracted() {
    let o = obs(
        ObservationEvent::UserMessage,
        Some("不要用 A，应该用 B"),
        None,
    );
    let out = extract_user_corrections(&[o]);
    assert_eq!(out.len(), 1);
    assert!(out[0].action.contains("Prefer B; avoid A."));
    assert_eq!(out[0].confidence, 0.7);
}

#[test]
fn tool_error_resolution_extracted() {
    let mut fail = obs(ObservationEvent::ToolComplete, None, Some("Grep"));
    fail.outcome = Some(ObservationOutcome::Failure);
    let mut ok = obs(ObservationEvent::ToolComplete, None, Some("Grep"));
    ok.outcome = Some(ObservationOutcome::Success);
    let out = extract_tool_error_resolutions(&[fail, ok]);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].domain, InstinctDomain::Debugging);
}

#[test]
fn repeated_sequence_extracted() {
    let mut o1 = obs(ObservationEvent::ToolStart, None, Some("Grep"));
    let mut o2 = obs(ObservationEvent::ToolStart, None, Some("Read"));
    let mut o3 = obs(ObservationEvent::ToolStart, None, Some("Edit"));
    o1.id = "g1".into();
    o2.id = "r1".into();
    o3.id = "e1".into();
    let mut o4 = obs(ObservationEvent::ToolStart, None, Some("Grep"));
    let mut o5 = obs(ObservationEvent::ToolStart, None, Some("Read"));
    let mut o6 = obs(ObservationEvent::ToolStart, None, Some("Edit"));
    o4.id = "g2".into();
    o5.id = "r2".into();
    o6.id = "e2".into();
    let out = extract_repeated_tool_sequences(&[o1, o2, o3, o4, o5, o6]);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].domain, InstinctDomain::Workflow);
}

#[test]
fn project_convention_extracted() {
    let o = obs(ObservationEvent::UserMessage, Some("项目约定：必须用 4 空格缩进"), None);
    let out = extract_project_conventions(&[o]);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].confidence, 0.4);
}
