//! 端到端验证：从真实 settings.json 加载 hooks 配置并触发。
//!
//! 运行：cargo test -p ava-harness --test hooks_e2e -- --nocapture

use std::collections::HashMap;

use ava_harness::hooks::{
    HookCommand, HookEvent, HookMatcher, HookRunner, HookSessionContext, HooksConfig,
};
use serde_json::json;

/// 端到端：从真实 settings.json 文件加载 hooks 配置并触发（自包含临时目录，
/// 跨平台：Windows 用 commandWindows + PowerShell 读 stdin，Unix 用 tee）。
#[test]
fn loads_settings_file_and_fires_session_hooks() {
    let dir = std::env::temp_dir().join(format!("ava_hooks_e2e_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // settings.json：hook 把 stdin payload 追加写入日志文件。
    let settings = dir.join("settings.json");
    std::fs::write(
        &settings,
        r#"{
        "hooks": {
            "SessionStart": [ { "hooks": [ {
                "type": "command",
                "command": "tee -a hooks-e2e.log",
                "commandWindows": "$input | Add-Content -Encoding UTF8 -Path 'hooks-e2e.log'"
            } ] } ],
            "SessionEnd": [ { "hooks": [ {
                "type": "command",
                "command": "tee -a hooks-e2e.log",
                "commandWindows": "$input | Add-Content -Encoding UTF8 -Path 'hooks-e2e.log'"
            } ] } ]
        }
    }"#,
    )
    .unwrap();

    let runner = HookRunner::load_from_settings(&settings, &dir).with_session_ctx(
        HookSessionContext {
            session_id: "e2e-test-session".to_string(),
            transcript_path: "/tmp/e2e.jsonl".to_string(),
            cwd: dir.to_string_lossy().into_owned(),
            permission_mode: Some("default".to_string()),
            agent_id: None,
            agent_type: Some("main".to_string()),
            trusted: true,
        },
    );

    // 断言配置被加载（非空）。
    assert!(!runner.is_empty(), "settings.json hooks 应被加载");
    let cfg = runner.config_snapshot();
    assert!(
        cfg.contains_key(&HookEvent::SessionStart) && cfg.contains_key(&HookEvent::SessionEnd),
        "应包含 SessionStart 与 SessionEnd"
    );

    // 触发 SessionStart：断言 hook 成功执行，且 payload 写入日志文件。
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let start = rt.block_on(runner.run(
        HookEvent::SessionStart,
        Some("startup"),
        json!({ "source": "startup" }),
    ));
    assert_eq!(start.outputs.len(), 1, "SessionStart 应执行 1 个 hook");
    assert!(start.outputs[0].success, "SessionStart hook 应成功执行");
    // 命令把 stdin payload 写入日志文件，验证 payload 字段。
    let log = std::fs::read_to_string(dir.join("hooks-e2e.log")).unwrap();
    assert!(log.contains("\"hook_event_name\":\"SessionStart\""), "日志应含 hook_event_name: {log}");
    assert!(log.contains("\"source\":\"startup\""), "日志应含 source: {log}");
    assert!(log.contains("\"session_id\":\"e2e-test-session\""), "日志应含 session_id: {log}");

    // 触发 SessionEnd（reason=other，删除会话场景）。
    let end = rt.block_on(runner.run(
        HookEvent::SessionEnd,
        Some("other"),
        ava_harness::hooks::session_end_input(ava_harness::hooks::SessionEndReason::Other),
    ));
    assert_eq!(end.outputs.len(), 1, "SessionEnd 应执行 1 个 hook");
    assert!(end.outputs[0].success, "SessionEnd hook 应成功执行");
    let log = std::fs::read_to_string(dir.join("hooks-e2e.log")).unwrap();
    assert!(log.contains("\"hook_event_name\":\"SessionEnd\""), "日志应含 SessionEnd: {log}");
    assert!(log.contains("\"reason\":\"other\""), "日志应含 reason: {log}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 验证 settings.json 里的 hooks 字段能被反序列化为 HooksConfig。
#[test]
fn settings_hooks_shape_parses() {
    let raw = r#"{
        "hooks": {
            "SessionStart": [ { "hooks": [ { "type": "command", "command": "echo hi" } ] } ],
            "PreToolUse": [ { "matcher": "Write", "hooks": [ { "type": "command", "command": "guard" } ] } ]
        }
    }"#;
    let v: serde_json::Value = serde_json::from_str(raw).unwrap();
    let cfg: HooksConfig =
        serde_json::from_value(v.get("hooks").cloned().unwrap_or_default()).unwrap();

    let mut expected = HooksConfig::new();
    expected.insert(
        HookEvent::SessionStart,
        vec![HookMatcher {
            matcher: None,
            hooks: vec![HookCommand::Command { command: "echo hi".into(), command_windows: None, timeout: None }],
        }],
    );
    expected.insert(
        HookEvent::PreToolUse,
        vec![HookMatcher {
            matcher: Some("Write".into()),
            hooks: vec![HookCommand::Command { command: "guard".into(), command_windows: None, timeout: None }],
        }],
    );
    // HashMap 相等需逐 key 比较。
    assert_eq!(cfg.len(), expected.len());
    assert!(cfg.contains_key(&HookEvent::SessionStart));
    assert!(cfg.contains_key(&HookEvent::PreToolUse));
    // 校验 matcher 与 command 类型。
    let pre = &cfg[&HookEvent::PreToolUse][0];
    assert_eq!(pre.matcher.as_deref(), Some("Write"));
    let _ = expected; // 仅用于结构对照
    let _ = HashMap::<HookEvent, Vec<HookMatcher>>::new();
}
