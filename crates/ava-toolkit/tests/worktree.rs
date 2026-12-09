//! ava-toolkit worktree 工具集成测试。
//!
//! 基于真实临时 git 仓库验证 EnterWorktree / ExitWorktree 的端到端行为。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::process::Command;
use std::sync::Arc;

use ava_harness::tool::{AgentTool, ToolProgressFn};
use ava_providers::types::ToolCall;
use ava_toolkit::worktree_tools::worktree_tools;
use ava_worktree::WorktreeManager;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

fn init_repo(dir: &std::path::Path) {
    Command::new("git").args(["init", "-q", "-b", "main"]).current_dir(dir).status().unwrap();
    Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(dir)
        .status()
        .unwrap();
    Command::new("git")
        .args(["config", "user.name", "Test"])
        .current_dir(dir)
        .status()
        .unwrap();
    std::fs::write(dir.join("README.md"), "# repo\n").unwrap();
    Command::new("git").args(["add", "."]).current_dir(dir).status().unwrap();
    Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(dir)
        .status()
        .unwrap();
}

fn tmpdir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_tk_wt_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 测试执行 helper：以原生契约调用工具，返回 details（错误归一为 message 字符串）。
async fn run(tool: &dyn AgentTool, args: Value) -> Result<Value, String> {
    let call = ToolCall { id: "t".into(), name: tool.definition().name, arguments: args };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}) as ToolProgressFn)
        .await
        .map(|r| r.details)
        .map_err(|f| f.message)
}

#[tokio::test]
async fn enter_and_exit_keep() {
    let dir = tmpdir("keep");
    init_repo(&dir);
    let mgr = Arc::new(WorktreeManager::discover(&dir).await.unwrap());
    let tools = worktree_tools(mgr);
    let enter = tools.iter().find(|t| t.definition().name == "EnterWorktree").unwrap();
    let exit = tools.iter().find(|t| t.definition().name == "ExitWorktree").unwrap();

    let res = run(enter.as_ref(), json!({ "session_id": "s1", "name": "feature-x" }))
        .await
        .unwrap();
    let path = res["worktree_path"].as_str().unwrap().to_string();
    assert!(std::path::Path::new(&path).is_dir());
    assert_eq!(res["worktree_branch"].as_str(), Some("worktree/feature-x"));

    // keep 保留目录。
    let res = run(exit.as_ref(), json!({ "action": "keep", "worktree_name": "feature-x" }))
        .await
        .unwrap();
    assert_eq!(res["action"], json!("keep"));
    assert!(std::path::Path::new(&path).is_dir());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn enter_and_exit_remove_clean() {
    let dir = tmpdir("remove");
    init_repo(&dir);
    let mgr = Arc::new(WorktreeManager::discover(&dir).await.unwrap());
    let tools = worktree_tools(mgr);
    let enter = tools.iter().find(|t| t.definition().name == "EnterWorktree").unwrap();
    let exit = tools.iter().find(|t| t.definition().name == "ExitWorktree").unwrap();

    let res = run(enter.as_ref(), json!({ "session_id": "s1", "name": "clean" }))
        .await
        .unwrap();
    let path = res["worktree_path"].as_str().unwrap().to_string();

    // remove 干净 worktree 成功。
    let res = run(exit.as_ref(), json!({ "action": "remove", "worktree_name": "clean" }))
        .await
        .unwrap();
    assert_eq!(res["action"], json!("remove"));
    assert!(!std::path::Path::new(&path).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn remove_refuses_dirty_without_discard() {
    let dir = tmpdir("dirty");
    init_repo(&dir);
    let mgr = Arc::new(WorktreeManager::discover(&dir).await.unwrap());
    let tools = worktree_tools(mgr);
    let enter = tools.iter().find(|t| t.definition().name == "EnterWorktree").unwrap();
    let exit = tools.iter().find(|t| t.definition().name == "ExitWorktree").unwrap();

    let res = run(enter.as_ref(), json!({ "session_id": "s1", "name": "dirty" }))
        .await
        .unwrap();
    let path = res["worktree_path"].as_str().unwrap().to_string();
    // 制造未提交变更。
    std::fs::write(std::path::Path::new(&path).join("dirty.txt"), "x").unwrap();

    // 无 discard → 拒绝。
    let res = run(exit.as_ref(), json!({ "action": "remove", "worktree_name": "dirty" }))
        .await
        .unwrap();
    assert_eq!(res["requires_confirmation"], json!(true));
    assert!(std::path::Path::new(&path).exists());

    // discard=true → 强制删除。
    let res = run(
        exit.as_ref(),
        json!({ "action": "remove", "worktree_name": "dirty", "discard_changes": true }),
    )
    .await
    .unwrap();
    assert_eq!(res["action"], json!("remove"));
    assert!(!std::path::Path::new(&path).exists());
    let _ = std::fs::remove_dir_all(&dir);
}
