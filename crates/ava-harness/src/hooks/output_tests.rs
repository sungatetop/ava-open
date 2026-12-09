//! `output` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn process_output(command: &str, stdout: &str, stderr: &str, exit_code: Option<i32>) -> HookOutput {
    raw_output(command.to_string(), stdout.to_string(), stderr.to_string(), exit_code, exit_code == Some(0))
}

#[test]
fn plain_text_exit_zero_is_transcript_only() {
    let out = apply_semantics(process_output("echo hi", "hi\n", "", Some(0)), HookEvent::Stop, Transport::Process);
    assert_eq!(out.outcome, Some(Outcome::Success));
    assert_eq!(out.plain_text.as_deref(), Some("hi\n"));
    assert!(out.blocking_error.is_none());
    assert!(out.additional_context.is_none());
}

#[test]
fn exit_two_blocks_with_stderr() {
    let out = apply_semantics(process_output("guard", "", "not allowed", Some(2)), HookEvent::Stop, Transport::Process);
    assert_eq!(out.outcome, Some(Outcome::Blocking));
    assert_eq!(out.blocking_error.as_deref(), Some("[guard]: not allowed"));
}

#[test]
fn exit_two_empty_stderr_uses_placeholder() {
    let out = apply_semantics(process_output("guard", "", "  ", Some(2)), HookEvent::Stop, Transport::Process);
    assert_eq!(out.blocking_error.as_deref(), Some("[guard]: No stderr output"));
}

#[test]
fn other_nonzero_exit_is_non_blocking() {
    let out = apply_semantics(process_output("lint", "", "warn", Some(1)), HookEvent::PostToolUse, Transport::Process);
    assert_eq!(out.outcome, Some(Outcome::NonBlockingError));
    assert!(out.blocking_error.is_none());
}

#[test]
fn spawn_failure_is_non_blocking() {
    let out = apply_semantics(process_output("missing", "", "failed to start", None), HookEvent::Stop, Transport::Process);
    assert_eq!(out.outcome, Some(Outcome::NonBlockingError));
}

#[test]
fn json_decision_block_blocks() {
    let out = apply_semantics(
        process_output("h", r#"{"decision":"block","reason":"no"}"#, "", Some(0)),
        HookEvent::PreToolUse,
        Transport::Process,
    );
    assert_eq!(out.permission, Some(PermissionDecision::Deny));
    assert_eq!(out.blocking_error.as_deref(), Some("no"));
    assert_eq!(out.permission_decision_reason.as_deref(), Some("no"));
    assert_eq!(out.outcome, Some(Outcome::Blocking));
}

#[test]
fn json_decision_approve_allows() {
    let out = apply_semantics(
        process_output("h", r#"{"decision":"approve"}"#, "", Some(0)),
        HookEvent::PreToolUse,
        Transport::Process,
    );
    assert_eq!(out.permission, Some(PermissionDecision::Allow));
    assert!(out.blocking_error.is_none());
}

#[test]
fn json_continue_false_prevents_continuation() {
    let out = apply_semantics(
        process_output("h", r#"{"continue":false,"stopReason":"done"}"#, "", Some(0)),
        HookEvent::Stop,
        Transport::Process,
    );
    assert!(out.prevent_continuation);
    assert_eq!(out.stop_reason.as_deref(), Some("done"));
}

#[test]
fn pre_tool_use_hook_specific_full_mapping() {
    let stdout = r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"frozen file","updatedInput":{"path":"b.txt"}}}"#;
    let out = apply_semantics(
        process_output("h", stdout, "", Some(0)),
        HookEvent::PreToolUse,
        Transport::Process,
    );
    assert_eq!(out.permission, Some(PermissionDecision::Deny));
    assert_eq!(out.blocking_error.as_deref(), Some("frozen file"));
    assert_eq!(out.permission_decision_reason.as_deref(), Some("frozen file"));
    assert_eq!(out.updated_input.as_ref().unwrap()["path"], "b.txt");
}

#[test]
fn pre_tool_use_ask_decision() {
    let stdout = r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"ask","permissionDecisionReason":"confirm?"}}"#;
    let out = apply_semantics(
        process_output("h", stdout, "", Some(0)),
        HookEvent::PreToolUse,
        Transport::Process,
    );
    assert_eq!(out.permission, Some(PermissionDecision::Ask));
    assert!(out.blocking_error.is_none());
    assert_eq!(out.permission_decision_reason.as_deref(), Some("confirm?"));
}

#[test]
fn event_name_mismatch_is_error() {
    let stdout = r#"{"hookSpecificOutput":{"hookEventName":"PostToolUse","additionalContext":"x"}}"#;
    let out = apply_semantics(
        process_output("h", stdout, "", Some(0)),
        HookEvent::PreToolUse,
        Transport::Process,
    );
    assert_eq!(out.outcome, Some(Outcome::NonBlockingError));
    assert!(out.validation_error.unwrap().contains("incorrect event name"));
}

#[test]
fn unknown_hook_event_name_is_error() {
    let stdout = r#"{"hookSpecificOutput":{"hookEventName":"Mystery"}}"#;
    let out = apply_semantics(
        process_output("h", stdout, "", Some(0)),
        HookEvent::PreToolUse,
        Transport::Process,
    );
    assert_eq!(out.outcome, Some(Outcome::NonBlockingError));
}

#[test]
fn user_prompt_submit_requires_additional_context() {
    let stdout = r#"{"hookSpecificOutput":{"hookEventName":"UserPromptSubmit"}}"#;
    let out = apply_semantics(
        process_output("h", stdout, "", Some(0)),
        HookEvent::UserPromptSubmit,
        Transport::Process,
    );
    assert_eq!(out.outcome, Some(Outcome::NonBlockingError));
    assert!(out.validation_error.unwrap().contains("additionalContext"));
}

#[test]
fn user_prompt_submit_context_injected() {
    let stdout = r#"{"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"route to X"}}"#;
    let out = apply_semantics(
        process_output("h", stdout, "", Some(0)),
        HookEvent::UserPromptSubmit,
        Transport::Process,
    );
    assert_eq!(out.additional_context.as_deref(), Some("route to X"));
    assert_eq!(out.outcome, Some(Outcome::Success));
}

#[test]
fn session_start_full_mapping() {
    let stdout = r#"{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"ctx","initialUserMessage":"hi","watchPaths":["a","b"]}}"#;
    let out = apply_semantics(
        process_output("h", stdout, "", Some(0)),
        HookEvent::SessionStart,
        Transport::Process,
    );
    assert_eq!(out.additional_context.as_deref(), Some("ctx"));
    assert_eq!(out.initial_user_message.as_deref(), Some("hi"));
    assert_eq!(out.watch_paths, vec!["a", "b"]);
}

#[test]
fn invalid_json_downgrades_to_non_blocking() {
    let out = apply_semantics(
        process_output("h", "{\"broken", "", Some(0)),
        HookEvent::Stop,
        Transport::Process,
    );
    assert_eq!(out.outcome, Some(Outcome::NonBlockingError));
    assert!(out.validation_error.is_some());
    assert!(!out.success);
}

#[test]
fn suppress_output_hides_plain_text() {
    let stdout = r#"{"suppressOutput":true}"#;
    let out = apply_semantics(
        process_output("h", stdout, "", Some(0)),
        HookEvent::Stop,
        Transport::Process,
    );
    assert!(out.plain_text.is_none());
}

#[test]
fn system_message_recorded() {
    let out = apply_semantics(
        process_output("h", r#"{"systemMessage":"deploy started"}"#, "", Some(0)),
        HookEvent::PostToolUse,
        Transport::Process,
    );
    assert_eq!(out.system_message.as_deref(), Some("deploy started"));
}

#[test]
fn http_empty_body_is_empty_object() {
    let out = apply_semantics(
        raw_output("http http://x".to_string(), String::new(), String::new(), Some(200), true),
        HookEvent::SessionStart,
        Transport::Http,
    );
    assert_eq!(out.outcome, Some(Outcome::Success));
    assert!(out.additional_context.is_none());
}

#[test]
fn http_non_2xx_with_decision_still_blocks() {
    let out = apply_semantics(
        raw_output("http http://x".to_string(), r#"{"decision":"block","reason":"nope"}"#.to_string(), String::new(), Some(500), false),
        HookEvent::PreToolUse,
        Transport::Http,
    );
    assert_eq!(out.outcome, Some(Outcome::Blocking));
    assert_eq!(out.blocking_error.as_deref(), Some("nope"));
}

#[test]
fn http_non_2xx_plain_is_non_blocking() {
    let out = apply_semantics(
        raw_output("http http://x".to_string(), "boom".to_string(), String::new(), Some(500), false),
        HookEvent::Stop,
        Transport::Http,
    );
    assert_eq!(out.outcome, Some(Outcome::NonBlockingError));
}

#[test]
fn aggregated_permission_denied_beats_allow() {
    let mut agg = AggregatedHookResult::default();
    let allow = apply_semantics(
        process_output("a", r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow"}}"#, "", Some(0)),
        HookEvent::PreToolUse,
        Transport::Process,
    );
    agg.push(allow);
    let deny = apply_semantics(
        process_output("d", r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"no"}}"#, "", Some(0)),
        HookEvent::PreToolUse,
        Transport::Process,
    );
    agg.push(deny);
    assert_eq!(agg.permission, Some(PermissionDecision::Deny));
    assert_eq!(agg.permission_decision_reason.as_deref(), Some("no"));
    assert!(agg.blocked());
    assert_eq!(agg.outputs.len(), 2);
}

#[test]
fn aggregated_merges_contexts_and_prevent() {
    let mut agg = AggregatedHookResult::default();
    for text in ["one", "two"] {
        let stdout = format!(r#"{{"hookSpecificOutput":{{"hookEventName":"UserPromptSubmit","additionalContext":"{text}"}}}}"#);
        agg.push(apply_semantics(
            process_output("h", &stdout, "", Some(0)),
            HookEvent::UserPromptSubmit,
            Transport::Process,
        ));
    }
    agg.push(apply_semantics(
        process_output("s", r#"{"continue":false,"stopReason":"halt"}"#, "", Some(0)),
        HookEvent::Stop,
        Transport::Process,
    ));
    assert_eq!(agg.additional_contexts, vec!["one", "two"]);
    assert!(agg.prevent_continuation);
    assert_eq!(agg.stop_reason.as_deref(), Some("halt"));
}
