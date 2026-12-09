//! `model` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::json;

#[test]
fn program_round_trips_through_json() {
    let program = WorkflowProgram {
        name: "demo".to_string(),
        description: Some("示例".to_string()),
        when_to_use: None,
        declared_phases: vec![PhaseDecl {
            title: "调研".to_string(),
            detail: None,
        }],
        steps: vec![
            Step::Phase {
                id: None,
                title: "调研".to_string(),
            },
            Step::Parallel {
                id: Some("results".to_string()),
                steps: vec![
                    Step::Agent(AgentStep {
                        id: Some("a".to_string()),
                        prompt: "A".to_string(),
                        agent_type: Some("explore".to_string()),
                        model: None,
                        max_tokens: None,
                        max_turns: None,
                        structured_output: None,
                        label: Some("调研 A".to_string()),
                        phase: None,
                        isolation: None,
                    }),
                    Step::Agent(AgentStep {
                        id: None,
                        prompt: "B {{args.q}}".to_string(),
                        agent_type: None,
                        model: None,
                        max_tokens: None,
                        max_turns: None,
                        structured_output: None,
                        label: None,
                        phase: None,
                        isolation: None,
                    }),
                ],
            },
        ],
        max_concurrency: Some(4),
        budget_total_output_tokens: None,
        returns: Some("results".to_string()),
    };
    let json = serde_json::to_string(&program).unwrap_or_default();
    let back: WorkflowProgram = serde_json::from_str(&json).unwrap_or_else(|_| unreachable!());
    assert_eq!(back, program);
    assert!(json.contains(r#""kind":"parallel""#));
}

#[test]
fn validate_rejects_duplicate_ids_and_bad_returns() {
    let program = WorkflowProgram {
        name: "demo".to_string(),
        description: None,
        when_to_use: None,
        declared_phases: Vec::new(),
        steps: vec![
            Step::Agent(AgentStep {
                id: Some("x".to_string()),
                prompt: "1".to_string(),
                agent_type: None,
                model: None,
                max_tokens: None,
                max_turns: None,
                structured_output: None,
                label: None,
                phase: None,
                isolation: None,
            }),
            Step::Agent(AgentStep {
                id: Some("x".to_string()),
                prompt: "2".to_string(),
                agent_type: None,
                model: None,
                max_tokens: None,
                max_turns: None,
                structured_output: None,
                label: None,
                phase: None,
                isolation: None,
            }),
        ],
        max_concurrency: None,
        budget_total_output_tokens: None,
        returns: None,
    };
    assert_eq!(
        program.validate(),
        Err(crate::WorkflowError::InvalidProgram(
            "duplicate step id `x`".to_string()
        ))
    );

    let bad_returns = WorkflowProgram {
        steps: Vec::new(),
        returns: Some("missing".to_string()),
        ..program
    };
    assert!(matches!(
        bad_returns.validate(),
        Err(crate::WorkflowError::InvalidProgram(_))
    ));
}

#[test]
fn agent_result_serde_uses_tagged_kinds() {
    let ok = AgentRunResult::Ok {
        output: json!({"score": 3}),
        output_tokens: 10,
        token_count: 20,
        tool_count: 1,
        model: Some("m".to_string()),
    };
    let json = serde_json::to_string(&ok).unwrap();
    assert!(json.contains(r#""kind":"ok""#));
    let dead = AgentRunResult::Dead {
        reason: DeadReason::NoStructuredOutput,
        detail: None,
    };
    let json = serde_json::to_string(&dead).unwrap();
    assert!(json.contains(r#""kind":"dead""#));
}
