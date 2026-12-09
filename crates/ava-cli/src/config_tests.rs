//! `config` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn cli_args_parse_basic() {
    let args = CliArgs::try_parse_from(["ava", "hello"]).unwrap();
    assert_eq!(args.prompt.as_deref(), Some("hello"));
    assert!(!args.print);
    assert!(!args.continue_);
}

#[test]
fn cli_args_parse_print() {
    let args = CliArgs::try_parse_from(["ava", "-p", "hello"]).unwrap();
    assert_eq!(args.prompt.as_deref(), Some("hello"));
    assert!(args.print);
}

#[test]
fn cli_args_parse_continue() {
    let args = CliArgs::try_parse_from(["ava", "-c"]).unwrap();
    assert!(args.continue_);
}

#[test]
fn cli_args_parse_resume() {
    let args = CliArgs::try_parse_from(["ava", "-r", "abc123"]).unwrap();
    assert_eq!(args.resume, Some(Some("abc123".into())));
}

#[test]
fn cli_args_parse_resume_no_arg() {
    let args = CliArgs::try_parse_from(["ava", "-r"]).unwrap();
    assert!(args.resume.is_some());
}

#[test]
fn cli_args_parse_config_subcommand() {
    let args = CliArgs::try_parse_from(["ava", "config"]).unwrap();
    assert!(matches!(args.command, Some(CliCommand::Config)));
}

#[test]
fn cli_args_parse_doctor_subcommand() {
    let args = CliArgs::try_parse_from(["ava", "doctor"]).unwrap();
    assert!(matches!(args.command, Some(CliCommand::Doctor)));
}

#[test]
fn cli_args_parse_mcp_list() {
    let args = CliArgs::try_parse_from(["ava", "mcp", "list"]).unwrap();
    assert!(matches!(args.command, Some(CliCommand::Mcp { action: McpAction::List })));
}

#[test]
fn cli_args_parse_mcp_add() {
    let args = CliArgs::try_parse_from(["ava", "mcp", "add", "filesystem", "--command", "npx", "--args=-y @modelcontextprotocol/server-filesystem"]).unwrap();
    match args.command {
        Some(CliCommand::Mcp { action: McpAction::Add { name, command, .. } }) => {
            assert_eq!(name, "filesystem");
            assert_eq!(command.as_deref(), Some("npx"));
        }
        other => panic!("unexpected: {other:?}"),
    }
}

#[test]
fn cli_args_parse_project_purge() {
    let args = CliArgs::try_parse_from(["ava", "project", "purge", "-y"]).unwrap();
    match args.command {
        Some(CliCommand::Project { action: ProjectAction::Purge { yes, .. } }) => assert!(yes),
        other => panic!("unexpected: {other:?}"),
    }
}

#[test]
fn cli_args_parse_auth_status() {
    let args = CliArgs::try_parse_from(["ava", "auth", "status"]).unwrap();
    assert!(matches!(args.command, Some(CliCommand::Auth { action: AuthAction::Status { .. } })));
}

#[test]
fn cli_args_parse_auto_mode_defaults() {
    let args = CliArgs::try_parse_from(["ava", "auto-mode", "defaults"]).unwrap();
    assert!(matches!(args.command, Some(CliCommand::AutoMode { action: AutoModeAction::Defaults { .. } })));
}

#[test]
fn cli_args_parse_agents_json() {
    let args = CliArgs::try_parse_from(["ava", "agents", "--json"]).unwrap();
    match args.command {
        Some(CliCommand::Agents { json, .. }) => assert!(json),
        other => panic!("unexpected: {other:?}"),
    }
}

#[test]
fn cli_args_parse_logs() {
    let args = CliArgs::try_parse_from(["ava", "logs", "abc123"]).unwrap();
    match args.command {
        Some(CliCommand::Logs { id }) => assert_eq!(id, "abc123"),
        other => panic!("unexpected: {other:?}"),
    }
}

#[test]
fn cli_args_parse_new_flags() {
    let args = CliArgs::try_parse_from([
        "ava", "prompt",
        "--bare",
        "--add-dir", "/a", "--add-dir", "/b",
        "--append-system-prompt-file", "/sys.txt",
        "--agent", "code",
        "--effort", "high",
        "--fallback-model", "other",
        "--allow-dangerously-skip-permissions",
        "--debug-file", "/dbg.log",
    ])
    .unwrap();
    assert!(args.bare);
    assert_eq!(args.add_dir.len(), 2);
    assert_eq!(args.agent.as_deref(), Some("code"));
    assert_eq!(args.effort.as_deref(), Some("high"));
    assert!(args.allow_dangerously_skip_permissions);
}

#[test]
fn cli_args_output_format() {
    let args = CliArgs::try_parse_from(["ava", "-p", "hi", "--output-format", "json"]).unwrap();
    assert_eq!(args.output_format, "json");
}

#[test]
fn cli_args_all_flags() {
    let args = CliArgs::try_parse_from([
        "ava", "prompt",
        "-p",
        "-c",
        "--model", "gpt-4",
        "--temperature", "0.7",
        "--base-url", "http://localhost:8000/v1",
        "--api-key", "sk-test",
        "--session-id", "0x12345678-00000000",
        "--no-session-persistence",
        "--workspace", "/tmp/ws",
        "--data-dir", "/tmp/data",
        "--permission-mode", "acceptEdits",
        "--dangerously-skip-permissions",
        "--tools", "Bash Read",
        "--allowed-tools", "Bash",
        "--disallowed-tools", "Write",
        "--system-prompt", "be helpful",
        "--append-system-prompt", "be concise",
        "--max-turns", "20",
        "--max-tokens", "8192",
        "--json-schema", "{\"type\":\"object\"}",
        "--max-budget-usd", "0.5",
        "--debug",
        "--verbose",
        "--output-format", "stream-json",
    ])
    .unwrap();
    assert_eq!(args.prompt.as_deref(), Some("prompt"));
    assert!(args.print);
    assert!(args.continue_);
    assert_eq!(args.model.as_deref(), Some("gpt-4"));
    assert_eq!(args.temperature, Some(0.7));
    assert_eq!(args.base_url.as_deref(), Some("http://localhost:8000/v1"));
    assert_eq!(args.api_key.as_deref(), Some("sk-test"));
    assert_eq!(args.session_id.as_deref(), Some("0x12345678-00000000"));
    assert!(args.no_session_persistence);
    assert_eq!(args.permission_mode.as_deref(), Some("acceptEdits"));
    assert!(args.dangerously_skip_permissions);
    assert_eq!(args.tools.as_deref(), Some("Bash Read"));
    assert_eq!(args.allowed_tools.as_deref(), Some("Bash"));
    assert_eq!(args.disallowed_tools.as_deref(), Some("Write"));
    assert_eq!(args.system_prompt.as_deref(), Some("be helpful"));
    assert_eq!(args.append_system_prompt.as_deref(), Some("be concise"));
    assert_eq!(args.max_turns, Some(20));
    assert_eq!(args.max_tokens, 8192);
    assert!(args.debug);
    assert!(args.verbose);
    assert_eq!(args.output_format, "stream-json");
}

#[test]
fn settings_roundtrip_and_path_isolation() {
    let tmp = std::env::temp_dir().join(format!("ava_cli_cfg_rt_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let ws = std::path::Path::new("/tmp/proj-basedir");
    let path = SavedSettings::path_for(&tmp, ws);
    assert!(path.starts_with(&tmp), "path within data dir");

    let s = SavedSettings {
        base_url: Some("http://x/v1".into()),
        api_key: Some("sk-test".into()),
        model: Some("m1".into()),
        temperature: Some(0.3),
        max_tokens: Some(4096),
        max_turns: Some(12),
    };
    s.save(&tmp, ws).unwrap();
    let loaded = SavedSettings::load(&tmp, ws);
    assert_eq!(loaded.base_url.as_deref(), Some("http://x/v1"));
    assert_eq!(loaded.api_key.as_deref(), Some("sk-test"));
    assert_eq!(loaded.model.as_deref(), Some("m1"));
    assert_eq!(loaded.temperature, Some(0.3));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn missing_settings_fall_back_to_defaults() {
    let tmp = std::env::temp_dir().join(format!("ava_cli_cfg_df_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let ws = std::path::Path::new("/tmp/df-ws");
    let s = SavedSettings::load(&tmp, ws);
    assert_eq!(s.base_url.as_deref(), Some("http://127.0.0.1/v1"));
    // P2-d-3：默认设置不再携带硬编码模型（缺失由 from_args 显式报错）。
    assert_eq!(s.model, None);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn project_dir_isolation_between_workspaces() {
    let tmp = std::env::temp_dir().join(format!("ava_cli_cfg_iso_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let a = std::path::Path::new("/tmp/iso-a");
    let b = std::path::Path::new("/tmp/iso-b");
    let sa = SavedSettings { base_url: Some("a".into()), ..Default::default() };
    let sb = SavedSettings { base_url: Some("b".into()), ..Default::default() };
    sa.save(&tmp, a).unwrap();
    sb.save(&tmp, b).unwrap();
    assert_eq!(SavedSettings::load(&tmp, a).base_url.as_deref(), Some("a"));
    assert_eq!(SavedSettings::load(&tmp, b).base_url.as_deref(), Some("b"));
    let _ = std::fs::remove_dir_all(&tmp);
}
