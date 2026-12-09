//! `command` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::json;

#[test]
fn lifecycle_payload_constructors() {
    // SessionEnd reason 枚举与 payload。
    assert_eq!(SessionEndReason::PromptInputExit.as_str(), "prompt_input_exit");
    assert_eq!(session_end_input(SessionEndReason::Clear)["reason"], "clear");

    // PreCompact：custom_instructions 可选。
    let v = pre_compact_input("manual", Some("keep files"));
    assert_eq!(v["trigger"], "manual");
    assert_eq!(v["custom_instructions"], "keep files");
    assert!(pre_compact_input("auto", None).get("custom_instructions").is_none());

    // PostCompact：compact_summary 恒在。
    let v = post_compact_input("auto", "summary text");
    assert_eq!(v["trigger"], "auto");
    assert_eq!(v["compact_summary"], "summary text");

    // SubagentStart/Stop：agent 三元组 + stop_hook_active。
    let v = subagent_start_input("a1", "explore", Some("/tmp/a1.jsonl"));
    assert_eq!(v["agent_id"], "a1");
    assert_eq!(v["agent_type"], "explore");
    assert_eq!(v["agent_transcript_path"], "/tmp/a1.jsonl");
    let v = subagent_stop_input("a1", "explore", None, true);
    assert_eq!(v["stop_hook_active"], Value::Bool(true));
    assert!(v.get("agent_transcript_path").is_none());
}

fn config_with(events: HooksConfig) -> HookRunner {
    HookRunner::new(events, std::env::temp_dir().to_string_lossy().into_owned())
}

fn command_matcher(matcher: Option<&str>, command: &str) -> HookMatcher {
    HookMatcher {
        matcher: matcher.map(String::from),
        hooks: vec![HookCommand::Command {
            command: command.to_string(),
            command_windows: None,
            timeout: Some(10),
        }],
    }
}

#[test]
fn commands_for_matches_matcher() {
    let runner = config_with(HashMap::from([(
        HookEvent::PreToolUse,
        vec![
            command_matcher(Some("Write"), "echo write"),
            command_matcher(None, "echo any"),
        ],
    )]));

    let cmds = runner.commands_for(HookEvent::PreToolUse, Some("Write"));
    assert_eq!(cmds.len(), 2);
    let cmds = runner.commands_for(HookEvent::PreToolUse, Some("Read"));
    assert_eq!(cmds.len(), 1);
}

#[test]
fn commands_for_wildcard_and_pipe_and_regex() {
    let runner = config_with(HashMap::from([(
        HookEvent::PreToolUse,
        vec![
            command_matcher(Some("*"), "echo all"),
            command_matcher(Some("Write|Edit"), "echo pipe"),
            command_matcher(Some("^Ba.*h$"), "echo regex"),
        ],
    )]));

    let cmds = runner.commands_for(HookEvent::PreToolUse, Some("Bash"));
    assert_eq!(cmds.len(), 2);
    let cmds = runner.commands_for(HookEvent::PreToolUse, Some("Edit"));
    assert_eq!(cmds.len(), 2);
}

#[test]
fn no_match_query_runs_all_matchers() {
    // Stop/SessionEnd 等无 match_query 的事件不过滤 matcher。
    let runner = config_with(HashMap::from([(
        HookEvent::Stop,
        vec![
            command_matcher(Some("Write"), "echo a"),
            command_matcher(Some("Read|Grep"), "echo b"),
            command_matcher(None, "echo c"),
        ],
    )]));

    let cmds = runner.commands_for(HookEvent::Stop, None);
    assert_eq!(cmds.len(), 3);
}

#[test]
fn runs_command_hook_success() {
    let runner = config_with(HashMap::from([(
        HookEvent::Stop,
        vec![command_matcher(None, "echo hook-ran-ok")],
    )]));
    let aggregated = tokio_block(runner.run(HookEvent::Stop, None, json!({})));
    assert_eq!(aggregated.outputs.len(), 1);
    assert!(aggregated.outputs[0].success);
    assert_eq!(aggregated.outputs[0].outcome, Some(Outcome::Success));
}

#[test]
fn base_fields_merged_into_payload() {
    let runner = config_with(HashMap::from([(
        HookEvent::Stop,
        vec![command_matcher(None, "echo ctx")],
    )]))
    .with_session_ctx(HookSessionContext {
        session_id: "s-1".into(),
        transcript_path: "/tmp/t.jsonl".into(),
        cwd: "/w".into(),
        permission_mode: Some("default".into()),
        agent_id: None,
        agent_type: Some("main".into()),
        trusted: true,
    });
    assert_eq!(runner.session_ctx().session_id, "s-1");
    let base = runner.session_ctx().base_payload(HookEvent::Stop);
    assert_eq!(base["hook_event_name"], "Stop");
    assert_eq!(base["session_id"], "s-1");
    assert_eq!(base["cwd"], "/w");
    assert_eq!(base["permission_mode"], "default");
    assert_eq!(base["agent_type"], "main");
    assert!(base.get("agent_id").is_none());
}

#[test]
fn untrusted_workspace_skips_all_hooks() {
    let runner = config_with(HashMap::from([(
        HookEvent::Stop,
        vec![command_matcher(None, "echo should-not-run")],
    )]))
    .with_session_ctx(HookSessionContext {
        trusted: false,
        ..HookSessionContext::default()
    });
    let aggregated = tokio_block(runner.run(HookEvent::Stop, None, json!({})));
    assert!(aggregated.outputs.is_empty());
    assert!(!aggregated.blocked());
}

/// Windows/Unix 通用：stdin 管道写入不破坏执行（命令忽略 stdin）。
#[test]
fn stdin_write_does_not_break_execution() {
    let command = if cfg!(windows) {
        "Write-Output stdin-ok"
    } else {
        "echo stdin-ok"
    };
    let runner = config_with(HashMap::from([(
        HookEvent::UserPromptSubmit,
        vec![command_matcher(None, command)],
    )]));
    let aggregated = tokio_block(runner.run(HookEvent::UserPromptSubmit, None, json!({ "prompt": "hello" })));
    assert_eq!(aggregated.outputs.len(), 1);
    assert!(aggregated.outputs[0].success);
}

/// Unix 专属：验证 stdin 确实携带 JSON payload。
#[cfg(unix)]
#[test]
fn stdin_carries_payload_json() {
    let runner = config_with(HashMap::from([(
        HookEvent::PreToolUse,
        vec![command_matcher(Some("Write"), "head -c 400 > /dev/stdout")],
    )]));
    let aggregated = tokio_block(runner.run(
        HookEvent::PreToolUse,
        Some("Write"),
        hook_input("Write", &json!({ "path": "a.txt" })),
    ));
    let out = &aggregated.outputs[0];
    assert!(out.success, "stdout: {}", out.stdout);
    assert!(out.stdout.contains("\"tool_name\":\"Write\""), "stdout: {}", out.stdout);
    assert!(out.stdout.contains("\"hook_event_name\":\"PreToolUse\""), "stdout: {}", out.stdout);
    assert!(out.stdout.contains("\"cwd\""), "stdout: {}", out.stdout);
}

#[test]
fn http_hook_parses_json_output() {
    // 用本地不可达端口触发 request failed → 非阻塞错误路径（协议分支见 output.rs 单测）。
    let runner = config_with(HashMap::from([(
        HookEvent::Stop,
        vec![HookMatcher {
            matcher: None,
            hooks: vec![HookCommand::Http {
                url: "http://127.0.0.1:1/hook".to_string(),
                timeout: Some(2),
            }],
        }],
    )]));
    let aggregated = tokio_block(runner.run(HookEvent::Stop, None, json!({})));
    assert_eq!(aggregated.outputs.len(), 1);
    assert!(!aggregated.outputs[0].success);
    assert_eq!(aggregated.outputs[0].outcome, Some(Outcome::NonBlockingError));
}

#[test]
fn prompt_hook_is_placeholder_error() {
    let runner = config_with(HashMap::from([(
        HookEvent::Stop,
        vec![HookMatcher {
            matcher: None,
            hooks: vec![HookCommand::Prompt {
                prompt: "review".to_string(),
                timeout: None,
            }],
        }],
    )]));
    let aggregated = tokio_block(runner.run(HookEvent::Stop, None, json!({})));
    assert_eq!(aggregated.outputs[0].outcome, Some(Outcome::NonBlockingError));
    assert!(aggregated.outputs[0].stderr.contains("not implemented"));
}

/// 测试用 MCP 执行器：记录调用并返回可配置结果。
struct FakeMcpExecutor(std::sync::Mutex<Option<Result<String, String>>>);
impl HookMcpExecutor for FakeMcpExecutor {
    fn call(
        &self,
        server: &str,
        tool: &str,
        _input: Value,
        _timeout_secs: u64,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send + '_>>
    {
        let result = self.0.lock().unwrap().clone();
        let label = format!("{server}:{tool}");
        Box::pin(async move {
            match result {
                Some(Ok(out)) => Ok(format!("{label} -> {out}")),
                Some(Err(e)) => Err(e),
                None => Err("no executor configured".to_string()),
            }
        })
    }
}

#[test]
fn mcp_tool_routes_through_injected_executor() {
    let executor = Arc::new(FakeMcpExecutor(std::sync::Mutex::new(Some(Ok("ok".into())))));
    let runner = config_with(HashMap::from([(
        HookEvent::Stop,
        vec![HookMatcher {
            matcher: None,
            hooks: vec![HookCommand::McpTool {
                server: "my-server".to_string(),
                tool: "my-tool".to_string(),
                input: json!({}),
                timeout: Some(10),
            }],
        }],
    )]))
    .with_mcp_executor(executor);
    let aggregated = tokio_block(runner.run(HookEvent::Stop, None, json!({})));
    assert_eq!(aggregated.outputs.len(), 1);
    assert!(aggregated.outputs[0].success, "stdout: {}", aggregated.outputs[0].stdout);
    assert!(aggregated.outputs[0].stdout.contains("my-server:my-tool -> ok"));
}

#[test]
fn mcp_tool_without_executor_is_nonblocking_error() {
    let runner = config_with(HashMap::from([(
        HookEvent::Stop,
        vec![HookMatcher {
            matcher: None,
            hooks: vec![HookCommand::McpTool {
                server: "s".to_string(),
                tool: "t".to_string(),
                input: json!({}),
                timeout: Some(10),
            }],
        }],
    )]));
    let aggregated = tokio_block(runner.run(HookEvent::Stop, None, json!({})));
    assert_eq!(aggregated.outputs[0].outcome, Some(Outcome::NonBlockingError));
    assert!(aggregated.outputs[0].stderr.contains("no MCP executor"));
}

fn tokio_block<F: std::future::Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(fut)
}

#[test]
fn parse_hooks_from_extracts_hooks_field() {
    let v: Value = json!({
        "base_url": "http://x",
        "hooks": {
            "SessionStart": [ { "hooks": [ { "type": "command", "command": "a" } ] } ]
        }
    });
    let cfg = parse_hooks_from(&v);
    assert_eq!(cfg.len(), 1);
    assert!(cfg.contains_key(&HookEvent::SessionStart));
    // 无 hooks 字段 → 空配置。
    assert!(parse_hooks_from(&json!({ "base_url": "x" })).is_empty());
}

#[test]
fn parse_hooks_from_accepts_mcp_tool_tag() {
    // 配置契约的 tag 为蛇形 `mcp_tool`
    // （`rename_all = "lowercase"` 会错误生成 `mcptool`，须显式 rename）。
    let v: Value = json!({
        "hooks": {
            "PostToolUse": [ {
                "matcher": "Write",
                "hooks": [ {
                    "type": "mcp_tool",
                    "server": "demo",
                    "tool": "note",
                    "input": { "text": "hi" },
                    "timeout": 30
                } ]
            } ]
        }
    });
    let cfg = parse_hooks_from(&v);
    assert_eq!(cfg.len(), 1);
    let matchers = &cfg[&HookEvent::PostToolUse];
    assert_eq!(matchers.len(), 1);
    assert_eq!(matchers[0].hooks.len(), 1);
    assert_eq!(
        matchers[0].hooks[0],
        HookCommand::McpTool {
            server: "demo".into(),
            tool: "note".into(),
            input: json!({ "text": "hi" }),
            timeout: Some(30),
        }
    );
}

#[test]
fn parse_frontmatter_hooks_extracts_yaml_hooks_block() {
    let yaml = r#"
name: review
description: Review code.
hooks:
  UserPromptSubmit:
    - hooks:
        - type: command
          command: guard.sh
  PreToolUse:
    - matcher: Write|Edit
      hooks:
        - type: command
          command: check.sh
"#;
    let cfg = parse_frontmatter_hooks(yaml);
    assert!(cfg.contains_key(&HookEvent::UserPromptSubmit));
    assert!(cfg.contains_key(&HookEvent::PreToolUse));
    assert_eq!(cfg[&HookEvent::UserPromptSubmit].len(), 1);
    assert_eq!(
        cfg[&HookEvent::PreToolUse][0].matcher.as_deref(),
        Some("Write|Edit")
    );
    // 无 hooks 键 / 非 YAML → 空配置。
    assert!(parse_frontmatter_hooks("name: x\ndescription: y").is_empty());
    assert!(parse_frontmatter_hooks("not: : valid yaml [").is_empty());
}

#[test]
fn merge_configs_appends_across_sources_and_dedups() {
    // 来源 A：SessionStart + PreToolUse(Write)。
    let a = HashMap::from([
        (
            HookEvent::SessionStart,
            vec![command_matcher(None, "echo-a")],
        ),
        (
            HookEvent::PreToolUse,
            vec![command_matcher(Some("Write"), "guard-a")],
        ),
    ]);
    // 来源 B：SessionStart（同 handler 与 A 重复 → 去重）+ 新 matcher。
    let b = HashMap::from([
        (
            HookEvent::SessionStart,
            vec![command_matcher(None, "echo-a"), command_matcher(None, "echo-b")],
        ),
    ]);
    let merged = merge_configs([a, b]);

    // SessionStart：去重后仅剩 2 个 matcher 组（echo-a 只出现一次）。
    let ss = &merged[&HookEvent::SessionStart];
    assert_eq!(ss.len(), 2);
    assert_eq!(ss[0].hooks[0], HookCommand::Command { command: "echo-a".into(), command_windows: None, timeout: Some(10) });
    // PreToolUse 来自来源 A，保留。
    assert_eq!(merged[&HookEvent::PreToolUse].len(), 1);
}

#[test]
fn merge_configs_empty_sources_is_empty() {
    assert!(merge_configs(std::iter::empty::<HooksConfig>()).is_empty());
}
