//! `suggest_tool` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use async_trait::async_trait;
use ava_harness::tools::ToolRegistry;

/// 测试执行辅助：返回 details（Err 映射回 message，保持旧断言语义）。
async fn run(registry: Arc<dyn ToolRegistry>, arguments: Value) -> Result<Value, String> {
    let tool = ToolSuggest::new(registry);
    let call = ToolCall { id: "t".into(), name: tool.definition().name, arguments };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .map(|r| r.details)
        .map_err(|f| f.message)
}

/// 最小注册表桩：直接提供 search_infos。
struct StubRegistry(Vec<ToolSearchInfo>);

#[async_trait]
impl ToolRegistry for StubRegistry {
    fn schemas(&self) -> Vec<ToolDefinition> {
        self.0.iter().map(|i| i.definition.clone()).collect()
    }
    fn find_by_name(&self, name: &str) -> Option<ToolDefinition> {
        self.0.iter().find(|i| i.name == name).map(|i| i.definition.clone())
    }
    fn metadata(&self, _name: &str) -> Option<ToolMetadata> {
        None
    }
    fn search_infos(&self) -> Vec<ToolSearchInfo> {
        self.0.clone()
    }
    async fn execute(&self, _name: &str, _arguments: Value) -> Result<Value, String> {
        Ok(json!({}))
    }
}

fn info(name: &str, desc: &str) -> ToolSearchInfo {
    ToolSearchInfo {
        name: name.to_string(),
        search_text: format!("{name} {desc}"),
        definition: ToolDefinition {
            name: name.to_string(),
            description: Some(desc.to_string()),
            input_schema: json!({"type": "object"}),
        },
    }
}

#[tokio::test]
async fn suggests_relevant_tool_by_task() {
    let out = run(
        Arc::new(StubRegistry(vec![
            info("video_generation", "create videos from text prompts"),
            info("ReadFile", "read file contents from disk"),
            info("browser_automation", "drive a web browser"),
        ])),
        json!({ "task": "make a video", "max_results": 5 }),
    )
    .await
    .unwrap();
    assert_eq!(out["status"], "success");
    let tools = out["tools"].as_array().unwrap();
    assert!(!tools.is_empty());
    // 最相关工具应排第一。
    assert_eq!(tools[0]["name"], "video_generation");
}

#[tokio::test]
async fn returns_not_found_for_irrelevant_task() {
    let out = run(
        Arc::new(StubRegistry(vec![
            info("ReadFile", "read file contents"),
            info("Grep", "search text"),
        ])),
        json!({ "task": "zzzzzqqqqq unrelated" }),
    )
    .await
    .unwrap();
    assert_eq!(out["status"], "not_found");
}

#[tokio::test]
async fn suggests_deferred_usage_hint() {
    let out = run(
        Arc::new(StubRegistry(vec![info("video_generation", "create videos")])),
        json!({ "task": "generate a video" }),
    )
    .await
    .unwrap();
    let tools = out["tools"].as_array().unwrap();
    assert_eq!(tools[0]["exposure"], "deferred");
    assert!(tools[0]["usage_hint"].as_str().unwrap().contains("ToolSearch"));
}

#[tokio::test]
async fn empty_registry_returns_empty() {
    let out = run(Arc::new(StubRegistry(vec![])), json!({ "task": "anything" }))
        .await
        .unwrap();
    assert_eq!(out["status"], "empty");
}

#[tokio::test]
async fn chinese_task_matches_via_aliases() {
    // 中文任务描述经别名表扩展后命中英文语料（Ava3 会话实录：桌面自动化查询曾 not_found）。
    let out = run(
        Arc::new(StubRegistry(vec![
            info("Computer", "Control the computer's mouse and keyboard, take screenshots"),
            info("ReadFile", "read file contents from disk"),
        ])),
        json!({ "task": "桌面自动化，控制鼠标键盘，截屏" }),
    )
    .await
    .unwrap();
    assert_eq!(out["status"], "success");
    let tools = out["tools"].as_array().unwrap();
    assert_eq!(tools[0]["name"], "Computer");
}
