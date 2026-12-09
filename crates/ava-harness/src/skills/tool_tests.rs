//! `tool` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

/// 测试辅助：直接执行工具，取 `details`（错误降为 message 文本）。
async fn run(tool: &SkillTool, args: Value) -> Result<Value, String> {
    let call = ToolCall { id: "t".into(), name: tool.definition().name, arguments: args };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .map(|r| r.details)
        .map_err(|e| e.message)
}

fn tmp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_skill_tool_{name}_{}", std::process::id()));
    std::fs::create_dir_all(dir.join("skills").join("fmt")).unwrap();
    std::fs::write(
        dir.join("skills").join("fmt").join("SKILL.md"),
        "---\nname: fmt\ndescription: Format.\nallowed-tools: EditFile\n---\nFormat all files.",
    )
    .unwrap();
    dir
}

#[tokio::test]
async fn skill_tool_inline_execution() {
    let root = tmp("inline");
    let loader = Arc::new(Mutex::new(SkillLoader::new(vec![root.join("skills")])));
    let tool = SkillTool::new(Arc::clone(&loader), None, None);
    let out = run(&tool, json!({ "skill": "fmt" })).await.unwrap();
    assert_eq!(out["status"], "inline");
    assert_eq!(out["commandName"], "fmt");
    assert!(out["instructions"].as_str().unwrap().contains("Format all files."));
    assert_eq!(out["allowedTools"].as_array().map(std::vec::Vec::len), Some(1));
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn skill_tool_inline_appends_args() {
    let root = tmp("args");
    let loader = Arc::new(Mutex::new(SkillLoader::new(vec![root.join("skills")])));
    let tool = SkillTool::new(Arc::clone(&loader), None, None);
    let out = run(&tool, json!({ "skill": "fmt", "args": "src/main.rs" })).await.unwrap();
    let instr = out["instructions"].as_str().unwrap();
    assert!(instr.contains("Arguments:"));
    assert!(instr.contains("src/main.rs"));
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn skill_tool_rescan_on_miss_loads_created_skill() {
    let root = tmp("miss");
    let loader = Arc::new(Mutex::new(SkillLoader::new(vec![root.join("skills")])));
    let tool = SkillTool::new(Arc::clone(&loader), None, None);
    // 会话开始后新建技能。
    std::fs::create_dir_all(root.join("skills").join("new")).unwrap();
    std::fs::write(
        root.join("skills").join("new").join("SKILL.md"),
        "---\nname: new\ndescription: New.\n---\nbody",
    )
    .unwrap();
    let out = run(&tool, json!({ "skill": "new" })).await.unwrap();
    assert_eq!(out["commandName"], "new");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn unknown_skill_returns_error_with_available() {
    let root = tmp("unknown");
    let loader = Arc::new(Mutex::new(SkillLoader::new(vec![root.join("skills")])));
    let tool = SkillTool::new(Arc::clone(&loader), None, None);
    let out = run(&tool, json!({ "skill": "nope" })).await.unwrap();
    assert!(out["error"].as_str().unwrap().contains("unknown skill: nope"));
    assert_eq!(out["available"][0], "fmt");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn allow_gate_filters_skills() {
    let root = tmp("gate");
    let loader = Arc::new(Mutex::new(SkillLoader::new(vec![root.join("skills")])));
    // 门控实时咨询：fmt 被禁用。
    let gate: AllowGate = Some(Arc::new(|| HashSet::from(["other".to_string()])));
    let tool = SkillTool::new(Arc::clone(&loader), gate, None);
    let out = run(&tool, json!({ "skill": "fmt" })).await.unwrap();
    assert!(out["error"].as_str().unwrap().contains("unknown skill: fmt"));
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn skill_tool_fork_execution_uses_host() {
    let root = tmp("fork");
    // 带 context: fork 的技能。
    std::fs::create_dir_all(root.join("skills").join("gen")).unwrap();
    std::fs::write(
        root.join("skills").join("gen").join("SKILL.md"),
        "---\nname: gen\ndescription: Generate.\ncontext: fork\n---\nGenerate a file.",
    )
    .unwrap();
    let loader = Arc::new(Mutex::new(SkillLoader::new(vec![root.join("skills")])));
    let host: Arc<dyn SubAgentHost> = Arc::new(MockHost);
    let tool = SkillTool::new(Arc::clone(&loader), None, Some(host));
    let out = run(&tool, json!({ "skill": "gen" })).await.unwrap();
    assert_eq!(out["status"], "forked");
    assert_eq!(out["result"], "forked-result");
    let _ = std::fs::remove_dir_all(&root);
}

/// 测试用子 Agent 宿主（返回固定结果）。
struct MockHost;

impl SubAgentHost for MockHost {
    fn run<'a>(
        &'a self,
        _prompt: &'a str,
        _opts: SubAgentOptions,
        _on_progress: Option<crate::agents::SubAgentProgressFn>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<crate::agents::host::SubAgentResult, String>> + Send + 'a>> {
        Box::pin(async {
            Ok(crate::agents::host::SubAgentResult {
                kind: "ok".into(),
                agent_id: Some("agent-1".into()),
                output: "forked-result".into(),
                structured: None,
                model: None,
                token_count: 0,
                tool_count: 0,
                input_tokens: 0,
                output_tokens: 0,
                cost_usd: 0.0,
                worktree_path: None,
            })
        })
    }
}

// ---- DiscoverSkills ----

/// 两个技能的技能库（fmt 可被 "format" 词元命中；note-taker 无交集）。
fn two_skill_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_discover_tool_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let skills = dir.join("skills");
    for (skill, description, body) in [
        ("fmt", "Format.", "Format all files with the formatter."),
        ("note-taker", "Take notes.", "Write down meeting notes."),
    ] {
        std::fs::create_dir_all(skills.join(skill)).unwrap();
        std::fs::write(
            skills.join(skill).join("SKILL.md"),
            format!("---\nname: {skill}\ndescription: {description}\n---\n\n{body}"),
        )
        .unwrap();
    }
    dir
}

/// 测试辅助：直接执行 DiscoverSkills 工具，取 (content 文本, details)。
async fn run_discover(
    tool: &DiscoverSkillsTool,
    args: Value,
) -> Result<(String, Value), String> {
    let call = ToolCall { id: "t".into(), name: tool.definition().name, arguments: args };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .map(|r| {
            let text = match r.content.first() {
                Some(ContentBlock::Text { text }) => text.clone(),
                _ => String::new(),
            };
            (text, r.details)
        })
        .map_err(|e| e.message)
}

#[tokio::test]
async fn discover_skills_tool_renders_results() {
    let root = two_skill_dir("render");
    let loader = Arc::new(Mutex::new(SkillLoader::new(vec![root.join("skills")])));
    let tool = DiscoverSkillsTool::new(Arc::clone(&loader), None);
    let (content, details) =
        run_discover(&tool, json!({ "description": "format" })).await.unwrap();
    assert_eq!(details["count"], 1);
    assert_eq!(details["results"][0]["name"], "fmt");
    assert!(content.starts_with("Found 1 relevant skill(s):\n\n"));
    assert!(content.contains("1. **fmt** (score:"));
    assert!(content.contains("\n   Format."));
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn discover_skills_tool_limit_caps_results() {
    let root = two_skill_dir("limit");
    let loader = Arc::new(Mutex::new(SkillLoader::new(vec![root.join("skills")])));
    let tool = DiscoverSkillsTool::new(Arc::clone(&loader), None);
    // "format note" 双词元同时命中两个技能，limit=1 截取榜首。
    let (_, details) =
        run_discover(&tool, json!({ "description": "format note", "limit": 1 })).await.unwrap();
    assert_eq!(details["count"], 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn discover_skills_tool_empty_results_message() {
    let root = two_skill_dir("empty");
    let loader = Arc::new(Mutex::new(SkillLoader::new(vec![root.join("skills")])));
    let tool = DiscoverSkillsTool::new(Arc::clone(&loader), None);
    let (content, details) =
        run_discover(&tool, json!({ "description": "zzzqqq" })).await.unwrap();
    assert_eq!(details["count"], 0);
    assert_eq!(content, "No matching skills found for that description.");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn discover_skills_tool_respects_allow_gate() {
    let root = two_skill_dir("gate");
    let loader = Arc::new(Mutex::new(SkillLoader::new(vec![root.join("skills")])));
    // 门控实时咨询：note-taker 被禁用。
    let gate: AllowGate = Some(Arc::new(|| HashSet::from(["fmt".to_string()])));
    let tool = DiscoverSkillsTool::new(Arc::clone(&loader), gate);
    let (_, details) =
        run_discover(&tool, json!({ "description": "format note" })).await.unwrap();
    assert_eq!(details["count"], 1);
    assert_eq!(details["results"][0]["name"], "fmt");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn discover_skills_tool_rescans_on_empty_index() {
    let root = two_skill_dir("rescan");
    // 会话开始后新建技能（loader 构造时目录为空）。
    let loader = Arc::new(Mutex::new(SkillLoader::new(vec![root.join("skills")])));
    let tool = DiscoverSkillsTool::new(Arc::clone(&loader), None);
    let (content, details) =
        run_discover(&tool, json!({ "description": "format" })).await.unwrap();
    assert_eq!(details["count"], 1);
    assert!(content.contains("**fmt**"));
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn discover_skills_tool_missing_description_fails() {
    let root = two_skill_dir("missing");
    let loader = Arc::new(Mutex::new(SkillLoader::new(vec![root.join("skills")])));
    let tool = DiscoverSkillsTool::new(Arc::clone(&loader), None);
    let err = run_discover(&tool, json!({})).await.unwrap_err();
    assert!(err.contains("missing 'description'"));
    let _ = std::fs::remove_dir_all(&root);
}
