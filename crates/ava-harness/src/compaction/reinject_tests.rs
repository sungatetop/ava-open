//! `reinject` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::message::{AssistantMessage, UserMessage};

/// 工作区根（临时目录，用后清理）。
struct Ws(PathBuf);

impl Ws {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("ava_reinject_{}_{}", std::process::id(), tag));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, rel: &str, content: &str) -> String {
        let abs = self.0.join(rel);
        std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
        std::fs::write(&abs, content).unwrap();
        rel.to_string()
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Ws {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// assistant 消息：单个工具调用（input.path = path）。
fn tool_use(name: &str, path: &str) -> AgentMessage {
    AgentMessage::Assistant(AssistantMessage {
        content: vec![ContentBlock::ToolUse {
            id: "c1".into(),
            name: name.into(),
            input: serde_json::json!({ "path": path }),
        }],
        ..AssistantMessage::empty("m")
    })
}

/// assistant 消息：无 path 字段的工具调用（如 shell）。
fn tool_use_without_path(name: &str) -> AgentMessage {
    AgentMessage::Assistant(AssistantMessage {
        content: vec![ContentBlock::ToolUse {
            id: "c1".into(),
            name: name.into(),
            input: serde_json::json!({ "command": "ls" }),
        }],
        ..AssistantMessage::empty("m")
    })
}

fn user(text: &str) -> AgentMessage {
    AgentMessage::User(UserMessage::text(text))
}

#[test]
fn collects_folded_reads_most_recent_first_skipping_retained() {
    let ws = Ws::new("files");
    ws.write("a.txt", "alpha");
    ws.write("b.txt", "bravo");
    ws.write("c.txt", "charlie");
    // 折叠段：a.txt（旧）→ b.txt（新）；保留段已读 c.txt（跳过）。
    let messages = vec![
        user("task"),
        tool_use("ReadFile", "a.txt"),
        tool_use("ReadFile", "b.txt"),
        user("follow-up"),
        tool_use("ReadFile", "c.txt"),
    ];
    let att = collect_reinject(&messages, 3, ws.path()).expect("attachment");
    assert_eq!(
        att.files,
        vec![
            ReinjectFile { path: "b.txt".into(), content: "bravo".into() },
            ReinjectFile { path: "a.txt".into(), content: "alpha".into() },
        ],
        "最近访问序，跳过保留段已读"
    );
    assert_eq!(att.plan, None);
}

#[test]
fn resolves_absolute_paths_directly() {
    let ws = Ws::new("abs");
    let abs = ws.0.join("abs.txt");
    std::fs::write(&abs, "absolute").unwrap();
    let messages = vec![user("t"), tool_use("ReadFile", abs.to_str().unwrap())];
    let att = collect_reinject(&messages, 2, ws.path()).expect("attachment");
    assert_eq!(att.files.len(), 1);
    assert_eq!(att.files[0].content, "absolute");
}

#[test]
fn caps_at_five_files() {
    let ws = Ws::new("cap");
    let mut messages = vec![user("t")];
    for i in 0..7 {
        ws.write(&format!("f{i}.txt"), "x");
        messages.push(tool_use("ReadFile", &format!("f{i}.txt")));
    }
    let att = collect_reinject(&messages, messages.len(), ws.path()).expect("attachment");
    assert_eq!(att.files.len(), POST_COMPACT_MAX_FILES_TO_RESTORE);
    assert_eq!(att.files[0].path, "f6.txt", "最近访问优先");
}

#[test]
fn budget_stops_before_overflow() {
    let ws = Ws::new("budget");
    // 旧文件 201_000 字符（≈50_250t > 50_000 预算），新文件 100 字符。
    ws.write("big.txt", &"x".repeat(201_000));
    ws.write("small.txt", &"y".repeat(100));
    let messages = vec![
        user("t"),
        tool_use("ReadFile", "big.txt"),
        tool_use("ReadFile", "small.txt"),
    ];
    let att = collect_reinject(&messages, messages.len(), ws.path()).expect("attachment");
    assert_eq!(att.files.len(), 1, "超预算即停，仅保留预算内文件");
    assert_eq!(att.files[0].path, "small.txt");
}

#[test]
fn collects_plan_from_folded_plan_writes() {
    let ws = Ws::new("plan");
    ws.write(".ava/plans/plan-abcd1234.md", "# step 1\n# step 2");
    let messages = vec![
        user("t"),
        tool_use_without_path("PowerShell"),
        tool_use("WriteFile", ".ava/plans/plan-abcd1234.md"),
        user("go"),
    ];
    let att = collect_reinject(&messages, 3, ws.path()).expect("attachment");
    assert_eq!(att.plan.as_deref(), Some("# step 1\n# step 2"), "重读 plan 文件当前内容");
    assert!(att.files.is_empty());
}

#[test]
fn non_plan_writes_do_not_collect_plan() {
    let ws = Ws::new("nonplan");
    ws.write("src/main.rs", "fn main() {}");
    let messages = vec![user("t"), tool_use("WriteFile", "src/main.rs")];
    assert_eq!(collect_reinject(&messages, messages.len(), ws.path()), None);
}

#[test]
fn returns_none_without_candidates_or_unreadable_files() {
    let ws = Ws::new("none");
    // 无读/写痕迹；不可读路径（文件不存在）跳过。
    let messages = vec![
        user("t"),
        tool_use_without_path("PowerShell"),
        tool_use("ReadFile", "missing.txt"),
    ];
    assert_eq!(collect_reinject(&messages, messages.len(), ws.path()), None);
    assert_eq!(collect_reinject(&[user("t")], 1, ws.path()), None, "无折叠材料");
}

#[test]
fn reinject_message_text_formats_files_and_plan() {
    let att = ReinjectAttachment {
        files: vec![ReinjectFile { path: "a.txt".into(), content: "alpha".into() }],
        plan: Some("# plan".into()),
    };
    let text = reinject_message_text(&att);
    assert!(text.contains("<file path=\"a.txt\">"));
    assert!(text.contains("alpha"));
    assert!(text.contains("<plan>\n# plan\n</plan>"));
    let files_only = reinject_message_text(&ReinjectAttachment { files: att.files, plan: None });
    assert!(!files_only.contains("<plan>"));
}
