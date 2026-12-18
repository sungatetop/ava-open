//! `prompt` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use serial_test::serial;

fn temp_dir(tag: &str) -> std::path::PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "ava_assembly_prompt_{}_{}_{}",
        tag,
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn deps(data_dir: &Path) -> PromptDeps<'_> {
    PromptDeps {
        default_model: "prov-a:model-a",
        data_dir,
        tool_discovery: None,
        memory_section: None,
    }
}

fn input(ws: &Path, agent_prompt: Option<&str>) -> AssemblyInput {
    AssemblyInput {
        workspace_path: ws.to_path_buf(),
        session_id: None,
        model: None,
        reasoning_effort: None,
        agent_prompt: agent_prompt.map(str::to_string),
        subagent: None,
        steering: None,
        scope: crate::assembly::AssemblyScope::Session,
        todo_store_path: None,
        todo_event_sink: None,
        turn_probe: None,
        active_tools: None,
        allowed_tools: None,
        excluded_tools: std::collections::HashSet::new(),
        tool_search_mode: crate::assembly::ToolSearchMode::Off,
        exec_mode_source: None,
        shell_escalator: None,
    }
}

#[test]
#[serial]
fn agent_prompt_takes_precedence_and_leads() {
    let ws = temp_dir("ws");
    let data_dir = temp_dir("data");
    let out = build_system_prompt(&deps(&data_dir), &input(&ws, Some("AGENT PROMPT")), &[])
        .unwrap()
        .prompt;
    assert!(out.starts_with("AGENT PROMPT"), "out: {out}");
    // 锚点 = 分节 1 长度（agent 提示词占位首分节）。
    let anchored =
        build_system_prompt(&deps(&data_dir), &input(&ws, Some("AGENT PROMPT")), &[]).unwrap();
    assert_eq!(anchored.agent_section1_len, "AGENT PROMPT".len());
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
#[serial]
fn default_prompt_contains_environment() {
    let ws = temp_dir("ws");
    let data_dir = temp_dir("data");
    let out = build_system_prompt(&deps(&data_dir), &input(&ws, None), &[])
        .unwrap()
        .prompt;
    assert!(!out.is_empty());
    // environment 分节注入 workspace 根路径。
    assert!(out.contains(ws.to_string_lossy().as_ref()), "out: {out}");
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
#[serial]
fn tool_section_renders_snippets_and_deduped_guidelines() {
    let ws = temp_dir("ws");
    let data_dir = temp_dir("data");
    let tools = vec![
        ToolPromptInfo {
            name: "ReadFile".into(),
            snippet: Some("Read a  file\nfrom the workspace".into()),
            guidelines: vec!["Use ReadFile to examine files.".into()],
        },
        // 无 snippet：Available tools 省略本工具（guidelines 仍汇总）。
        ToolPromptInfo {
            name: "Ghost".into(),
            snippet: None,
            guidelines: vec![
                "Use Ghost for séances.".into(),
                "  Use Ghost for séances.  ".into(), // trim 后同文，去重
            ],
        },
    ];
    let out = build_system_prompt(&deps(&data_dir), &input(&ws, None), &tools)
        .unwrap()
        .prompt;
    // snippet 单行归一渲染；无 snippet 工具不入列。
    assert!(
        out.contains("Available tools:\n- ReadFile: Read a file from the workspace"),
        "out: {out}"
    );
    assert!(!out.contains("- Ghost:"), "out: {out}");
    // Guidelines 汇总去重。
    assert!(
        out.contains("- Use ReadFile to examine files."),
        "out: {out}"
    );
    assert_eq!(
        out.matches("Use Ghost for séances").count(),
        1,
        "out: {out}"
    );
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
#[serial]
fn tool_section_omitted_without_contributions() {
    let ws = temp_dir("ws");
    let data_dir = temp_dir("data");
    // 空激活集：整节省略。
    let out = build_system_prompt(&deps(&data_dir), &input(&ws, None), &[])
        .unwrap()
        .prompt;
    assert!(!out.contains("Available tools"), "out: {out}");
    // 全员无 snippet 且无 guidelines：同样省略（不注入 `(none)` 噪声）。
    let plain = vec![ToolPromptInfo {
        name: "Ghost".into(),
        snippet: None,
        guidelines: Vec::new(),
    }];
    let out = build_system_prompt(&deps(&data_dir), &input(&ws, None), &plain)
        .unwrap()
        .prompt;
    assert!(!out.contains("Available tools"), "out: {out}");
    assert!(!out.contains("Guidelines"), "out: {out}");
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
#[serial]
fn file_reference_section_always_injected() {
    let ws = temp_dir("ws");
    let data_dir = temp_dir("data");
    // 无任何工具：文件引用分节仍注入（读取手段不绑定 ReadFile，Agent 自行选择）。
    let ghost = vec![ToolPromptInfo {
        name: "Ghost".into(),
        snippet: None,
        guidelines: Vec::new(),
    }];
    let out = build_system_prompt(&deps(&data_dir), &input(&ws, None), &ghost)
        .unwrap()
        .prompt;
    assert!(out.contains("## File References"), "out: {out}");
    assert!(out.contains("绝对路径"), "out: {out}");
    assert!(out.contains("不限于 ReadFile"), "out: {out}");

    // 有 ReadFile：分节位于 tools 分节之后。
    let tools = vec![ToolPromptInfo {
        name: "ReadFile".into(),
        snippet: Some("Read a file from the workspace".into()),
        guidelines: Vec::new(),
    }];
    let out = build_system_prompt(&deps(&data_dir), &input(&ws, None), &tools)
        .unwrap()
        .prompt;
    assert!(out.contains("## File References"), "out: {out}");
    assert!(out.contains("#\"path with spaces\""), "out: {out}");
    let (tools_pos, file_ref_pos) = (
        out.find("Available tools:").expect("tools section"),
        out.find("## File References").expect("file ref section"),
    );
    assert!(
        file_ref_pos > tools_pos,
        "file ref section must follow tools section, out: {out}"
    );
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
#[serial]
fn agent_prompt_interpolates_registered_vars() {
    // 自定义 agent 模板可引用 environment_vars 注册的系统事实变量（§3.4）。
    let ws = temp_dir("ws");
    let data_dir = temp_dir("data");
    let out = build_system_prompt(
        &deps(&data_dir),
        &input(
            &ws,
            Some("cwd={{cwd}} platform={{platform}} model={{model}}"),
        ),
        &[],
    )
    .unwrap()
    .prompt;
    assert!(
        out.starts_with(&format!("cwd={}", ws.to_string_lossy())),
        "out: {out}"
    );
    const PLATFORMS: [&str; 3] = ["Windows", "macOS", "Linux"];
    assert!(
        PLATFORMS
            .iter()
            .any(|p| out.contains(&format!("platform={p}"))),
        "out: {out}"
    );
    assert!(out.contains("model=prov-a:model-a"), "out: {out}");
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
#[serial]
fn memory_directory_section_lists_project_and_global_paths() {
    let ws = temp_dir("ws");
    let data_dir = temp_dir("data");
    let out = build_system_prompt(&deps(&data_dir), &input(&ws, None), &[])
        .unwrap()
        .prompt;
    // 未装配时分节缺席（deps 缺省 None）。
    assert!(!out.contains("## Memory"), "out: {out}");

    // 装配后分节含项目级 + 全局库路径，且为末分节。
    let section = memory_directory_section(
        &ava_harness::transcript::UserPartition::public(&data_dir),
        &ws,
    )
    .expect("section renders");
    assert!(section.contains(data_dir.join("memory").to_string_lossy().as_ref()));
    let expected_project = ava_harness::transcript::project_dir_for(&ws);
    assert!(section.contains(expected_project.as_str()));
    assert!(section.contains("`ReadMemory`"));
    assert!(section.contains("`memory_search`"));
    assert!(section.contains("`SaveMemory`"));

    let mut d = deps(&data_dir);
    d.memory_section = Some(section.clone());
    let out = build_system_prompt(&d, &input(&ws, None), &[])
        .unwrap()
        .prompt;
    assert!(out.contains("## Memory"), "out: {out}");
    assert!(out.ends_with(&section), "out: {out}");
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
#[serial]
fn agent_prompt_unknown_variable_fails_assembly() {
    // 未注册变量装配期报错（fail-fast，不留静默空串）。
    let ws = temp_dir("ws");
    let data_dir = temp_dir("data");
    let err =
        build_system_prompt(&deps(&data_dir), &input(&ws, Some("x={{nope}}")), &[]).unwrap_err();
    assert!(
        err.to_string()
            .contains("unknown prompt variable \"{{nope}}\""),
        "err: {err}"
    );
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
}
