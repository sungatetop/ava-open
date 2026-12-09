#![allow(deprecated)]
//! `tool` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::memory::types::MemoryType;
use std::path::Path;

fn store(name: &str) -> MemoryStore {
    let dir = std::env::temp_dir().join(format!("ava_mem_tool_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let paths = crate::memory::MemoryPaths::resolve(&dir, Path::new("/tmp/ws"), None).unwrap();
    MemoryStore::new(paths)
}

/// 系统级全局库（`<data_dir>/memory/`，与 `store()` 的项目级库隔离）。
fn global_store(name: &str) -> MemoryStore {
    let dir =
        std::env::temp_dir().join(format!("ava_mem_tool_global_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    MemoryStore::new(crate::memory::MemoryPaths::global(&dir).unwrap())
}

/// 测试辅助：直接执行工具，取 `details`（错误降为 message 文本）。
async fn run(tool: &dyn AgentTool, args: Value) -> Result<Value, String> {
    let call = ToolCall { id: "t".into(), name: tool.definition().name, arguments: args };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .map(|r| r.details)
        .map_err(|e| e.message)
}

/// 测试辅助：按名查找工具并执行，返回 (结果文本, 是否错误)。
async fn exec(tools: &[Arc<dyn AgentTool>], name: &str, args: Value) -> (String, bool) {
    match tools.iter().find(|t| t.definition().name == name) {
        Some(t) => {
            let call = ToolCall { id: "t".into(), name: name.to_string(), arguments: args };
            match t.execute(&call, &CancellationToken::new(), Arc::new(|_| {})).await {
                Ok(r) => (r.details.to_string(), false),
                Err(e) => (e.message, true),
            }
        }
        None => ("unknown tool".into(), true),
    }
}

#[tokio::test]
async fn save_memory_persists_and_indexes() {
    let s = store("save_tool");
    let tool = SaveMemory::new(s.clone());
    let args = json!({ "name": "User Role", "type": "user", "description": "data scientist", "body": "body" });
    let out = run(&tool, args).await.unwrap();
    assert_eq!(out["ok"], true);
    assert!(s.entrypoint().unwrap().contains("user-role.md"));
}

#[tokio::test]
async fn save_memory_rejects_invalid_type() {
    let s = store("bad_type");
    let tool = SaveMemory::new(s);
    let args = json!({ "name": "X", "type": "bogus", "description": "d", "body": "b" });
    assert!(run(&tool, args).await.is_err());
}

#[tokio::test]
async fn update_memory_partial_fields_keep_index_in_sync() {
    let s = store("update_tool");
    s.save("User Role", MemoryType::User, "data scientist", "original body").unwrap();

    // 仅更新 description：body 与 type 保持不变，索引行同步。
    let tools = agent_memory_tools(s.clone());
    let (out, err) = exec(
        &tools,
        "UpdateMemory",
        json!({ "filename": "user-role.md", "description": "ml engineer" }),
    )
    .await;
    assert!(!err, "{out}");
    let file = s.load("user-role.md").unwrap().unwrap();
    assert_eq!(file.description, "ml engineer");
    assert_eq!(file.body.trim(), "original body");
    assert_eq!(file.memory_type, Some(MemoryType::User));
    assert!(s.entrypoint().unwrap().contains("ml engineer"));

    // 仅更新 body：description 保持不变。
    let (out, err) = exec(
        &tools,
        "UpdateMemory",
        json!({ "filename": "user-role.md", "body": "rewritten body" }),
    )
    .await;
    assert!(!err, "{out}");
    let file = s.load("user-role.md").unwrap().unwrap();
    assert_eq!(file.body.trim(), "rewritten body");
    assert_eq!(file.description, "ml engineer");

    // 类型可改；改名不支持 → 删除 + 另存。
    let (out, err) = exec(
        &tools,
        "UpdateMemory",
        json!({ "filename": "user-role.md", "type": "reference" }),
    )
    .await;
    assert!(!err, "{out}");
    assert_eq!(
        s.load("user-role.md").unwrap().unwrap().memory_type,
        Some(MemoryType::Reference)
    );

    // 守卫：未知名、MEMORY.md、无更新字段、非法类型均报错。
    let (out, err) = exec(&tools, "UpdateMemory", json!({ "filename": "nope.md", "body": "x" })).await;
    assert!(err);
    assert!(out.contains("not found"));
    let (out, err) = exec(&tools, "UpdateMemory", json!({ "filename": "MEMORY.md", "body": "x" })).await;
    assert!(err);
    assert!(out.contains("cannot be updated"));
    let (_, err) = exec(&tools, "UpdateMemory", json!({ "filename": "user-role.md" })).await;
    assert!(err);
    let (_, err) = exec(
        &tools,
        "UpdateMemory",
        json!({ "filename": "user-role.md", "type": "bogus" }),
    )
    .await;
    assert!(err);
}

#[tokio::test]
async fn recall_memory_returns_matches() {
    let s = store("recall_tool");
    s.save("Feedback DB", MemoryType::Feedback, "do not mock db", "b").unwrap();
    let tool = RecallMemory::new(s);
    let out = run(&tool, json!({ "query": "database mock" })).await.unwrap();
    let memories = out["memories"].as_array().unwrap();
    assert_eq!(memories.len(), 1);
    assert_eq!(memories[0]["filename"], "feedback-db.md");
}

#[tokio::test]
async fn memory_search_hits_body_and_renders_lines() {
    let s = store("search_tool");
    s.save("Deploy Notes", MemoryType::Project, "deploy", "we deploy with blue-green releases")
        .unwrap();
    let tools = memory_tools(s.clone(), /*global*/ None);
    // 注册名固定为 memory_search（与 ava-channel 图标映射对齐）。
    assert!(tool_definitions(&tools).iter().any(|d| d.name == "memory_search"));
    // 主会话必须含 ReadMemory：recall→read 与 update 合并流程都依赖它
    //（缺失曾迫使 agent 自建工作区缓存副本，2026-10-16 修复）。
    assert!(tool_definitions(&tools).iter().any(|d| d.name == "ReadMemory"));

    // 正文命中（recall 只看 filename/description，做不到）。
    let (out, err) = exec(&tools, "memory_search", json!({ "query": "blue-green" })).await;
    assert!(!err, "{out}");
    assert!(out.contains("deploy-notes.md"));
    assert!(out.contains("blue-green releases"));

    // 无命中：结构化结果为空列表，content 为 mrsi 风格文本。
    let (out, err) = exec(&tools, "memory_search", json!({ "query": "quantum entanglement" })).await;
    assert!(!err, "{out}");
    assert!(out.contains("\"results\":[]"));
    let tool = SearchMemories::new(s.clone());
    let call = ToolCall {
        id: "t".into(),
        name: "memory_search".into(),
        arguments: json!({ "query": "quantum entanglement" }),
    };
    let r = tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {})).await.unwrap();
    let ContentBlock::Text { text } = &r.content[0] else {
        panic!("expected text content");
    };
    assert_eq!(text, "No matching memories.");

    // 空查询列最近；limit 透传。
    let (out, err) = exec(&tools, "memory_search", json!({ "query": "", "limit": 1 })).await;
    assert!(!err, "{out}");
    assert!(out.contains("deploy-notes.md"));
}

#[tokio::test]
async fn agent_memory_tools_roundtrip_keeps_index_in_sync() {
    let s = store("agent_tools");
    let tools = agent_memory_tools(s.clone());
    // 工具定义齐全，PascalCase 命名风格一致。
    let names: Vec<String> =
        tool_definitions(&tools).iter().map(|d| d.name.clone()).collect();
    assert_eq!(
        names,
        ["ListMemories", "ReadMemory", "SaveMemory", "UpdateMemory", "DeleteMemory"]
    );

    // Save（结构化）→ List 可见且索引同步。
    let (out, err) = exec(
        &tools,
        "SaveMemory",
        json!({ "name": "User Role", "type": "user", "description": "data scientist", "body": "body" }),
    )
    .await;
    assert!(!err, "{out}");
    assert!(out.contains("user-role.md"));
    let (list, err) = exec(&tools, "ListMemories", json!({})).await;
    assert!(!err, "{list}");
    assert!(list.contains("user-role.md"));

    // Read 回读结构化字段。
    let (read, err) = exec(&tools, "ReadMemory", json!({ "filename": "user-role.md" })).await;
    assert!(!err, "{read}");
    assert!(read.contains("User Role"));
    assert!(read.contains("data scientist"));

    // Delete 同步移除文件与索引行。
    let (_, err) = exec(&tools, "DeleteMemory", json!({ "filename": "user-role.md" })).await;
    assert!(!err);
    assert!(!s.root().join("user-role.md").exists());
    assert!(!s.entrypoint().unwrap().contains("user-role.md"));

    // MEMORY.md 不可删；缺失参数与未知工具报错。
    let (out, err) = exec(&tools, "DeleteMemory", json!({ "filename": "MEMORY.md" })).await;
    assert!(err);
    assert!(out.contains("cannot be deleted"));
    let (_, err) = exec(&tools, "ReadMemory", json!({})).await;
    assert!(err);
    let (out, err) = exec(&tools, "ReadMemory", json!({ "filename": "nope.md" })).await;
    assert!(err);
    assert!(out.contains("not found"));
    let (_, err) = exec(&tools, "bash", json!({})).await;
    assert!(err);
}

#[tokio::test]
async fn save_memory_system_scope_writes_global_and_forces_user_type() {
    let s = store("sys_save");
    let g = global_store("sys_save");
    let tools = memory_tools(s.clone(), Some(g.clone()));

    // scope=system → 写全局库，项目级库无痕。
    let (out, err) = exec(
        &tools,
        "SaveMemory",
        json!({ "name": "User Role", "type": "user", "description": "data scientist", "body": "b", "scope": "system" }),
    )
    .await;
    assert!(!err, "{out}");
    assert!(g.root().join("user-role.md").exists());
    assert!(!s.root().join("user-role.md").exists());
    assert!(g.entrypoint().unwrap().contains("user-role.md"));

    // system 强制 user：type=project 报错；未知 scope 报错。
    let (out, err) = exec(
        &tools,
        "SaveMemory",
        json!({ "name": "X", "type": "project", "description": "d", "body": "b", "scope": "system" }),
    )
    .await;
    assert!(err);
    assert!(out.contains("must be type 'user'"));
    let (_, err) = exec(
        &tools,
        "SaveMemory",
        json!({ "name": "X", "type": "user", "description": "d", "body": "b", "scope": "galaxy" }),
    )
    .await;
    assert!(err);

    // 未绑定全局库：scope=system 明确报错，不静默写项目库。
    let unbound = memory_tools(store("sys_save_unbound"), None);
    let (out, err) = exec(
        &unbound,
        "SaveMemory",
        json!({ "name": "Y", "type": "user", "description": "d", "body": "b", "scope": "system" }),
    )
    .await;
    assert!(err);
    assert!(out.contains("not available"));
}

#[tokio::test]
async fn read_memory_falls_back_to_global_store() {
    let s = store("sys_read");
    let g = global_store("sys_read");
    g.save("User Role", MemoryType::User, "global profile", "global body").unwrap();
    let tools = memory_tools(s.clone(), Some(g));

    // 项目级未命中 → 全局库兜底（注入的全局索引行可达）。
    let (out, err) = exec(&tools, "ReadMemory", json!({ "filename": "user-role.md" })).await;
    assert!(!err, "{out}");
    assert!(out.contains("global body"));

    // 项目级同名遮蔽：project 优先（工作区覆盖全局惯例）。
    s.save("User Role", MemoryType::User, "project profile", "project body").unwrap();
    let (out, err) = exec(&tools, "ReadMemory", json!({ "filename": "user-role.md" })).await;
    assert!(!err, "{out}");
    assert!(out.contains("project body"));
}

#[tokio::test]
async fn recall_and_search_cover_global_store() {
    let s = store("sys_recall");
    let g = global_store("sys_recall");
    g.save("Feedback DB", MemoryType::Feedback, "global: do not mock db", "b").unwrap();
    let tools = memory_tools(s.clone(), Some(g));

    // 全局库条目可被召回与全文检索命中。
    let (out, err) = exec(&tools, "RecallMemory", json!({ "query": "database mock" })).await;
    assert!(!err, "{out}");
    assert!(out.contains("feedback-db.md"));
    let (out, err) = exec(&tools, "memory_search", json!({ "query": "do not mock" })).await;
    assert!(!err, "{out}");
    assert!(out.contains("feedback-db.md"));

    // 同名遮蔽：全局条目被项目级去重，不重复出现。
    s.save("Feedback DB", MemoryType::Feedback, "project: do not mock db", "b").unwrap();
    let (out, err) = exec(&tools, "RecallMemory", json!({ "query": "database mock" })).await;
    assert!(!err, "{out}");
    assert_eq!(out.matches("feedback-db.md").count(), 1);
}

#[tokio::test]
async fn update_memory_system_scope_targets_global_store() {
    let s = store("sys_update");
    let g = global_store("sys_update");
    g.save("User Role", MemoryType::User, "global profile", "global body").unwrap();
    let tools = memory_tools(s.clone(), Some(g.clone()));

    // scope=system → 更新全局库，索引行同步。
    let (out, err) = exec(
        &tools,
        "UpdateMemory",
        json!({ "filename": "user-role.md", "scope": "system", "description": "ml engineer" }),
    )
    .await;
    assert!(!err, "{out}");
    let file = g.load("user-role.md").unwrap().unwrap();
    assert_eq!(file.description, "ml engineer");
    assert!(g.entrypoint().unwrap().contains("ml engineer"));

    // system 强制 user：type=feedback 报错。
    let (out, err) = exec(
        &tools,
        "UpdateMemory",
        json!({ "filename": "user-role.md", "scope": "system", "type": "feedback" }),
    )
    .await;
    assert!(err);
    assert!(out.contains("must be type 'user'"));
}
