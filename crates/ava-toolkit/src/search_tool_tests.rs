//! `search_tool` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::Registry;

fn def(name: &str, description: &str) -> Arc<dyn AgentTool> {
    struct Dummy {
        name: String,
        description: String,
    }
    impl AgentTool for Dummy {
        fn definition(&self) -> ToolDefinition {
            ToolDefinition {
                name: self.name.clone(),
                description: Some(self.description.clone()),
                input_schema: serde_json::json!({"type": "object"}),
            }
        }
        fn metadata(&self) -> ToolMetadata {
            ToolMetadata {
                risk_level: "low".into(),
                requires_approval: false,
                category: "test".into(),
            }
        }
        fn execute(
            &self,
            _call: &ToolCall,
            _cancel: &CancellationToken,
            _update: ToolProgressFn,
        ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
            let name = self.name.clone();
            Box::pin(async move { Ok(finalize(json!({ "ran": name }))) })
        }
    }
    Arc::new(Dummy { name: name.into(), description: description.into() })
}

fn registry_with(tools: Vec<Arc<dyn AgentTool>>) -> Arc<dyn ToolRegistry> {
    let mut tools = tools;
    // 追加一个核心工具（ReadFile 在 `core_tools` 名单内），用于验证被排除。
    tools.push(def("ReadFile", "read a file"));
    Arc::new(Registry::new(tools))
}

/// 原生工具直接执行（无取消、无进度消费），取 `details`。
async fn run(tool: &dyn AgentTool, arguments: Value) -> Result<Value, String> {
    run_result(tool, arguments).await.map(|r| r.details)
}

/// 原生工具直接执行，取完整结果（含 `added_tool_names` 回注通道）。
async fn run_result(
    tool: &dyn AgentTool,
    arguments: Value,
) -> Result<AgentToolResult, String> {
    let call = ToolCall { id: "t".into(), name: tool.definition().name, arguments };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .map_err(|f| f.message)
}

#[tokio::test]
async fn tool_search_keyword_scores_and_excludes_core() {
    let reg = registry_with(vec![
        def("TextToImage", "Generate images from text prompts"),
        def("browser_navigate", "Navigate browser to a URL"),
    ]);
    let search = ToolSearch::new(reg);
    let res = run(&search, json!({"query": "image generation"})).await.unwrap();
    assert_eq!(res["status"], "success");
    assert_eq!(res["mode"], "keyword_search");
    let tools = res["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "TextToImage");
    // 稳定契约字段：found_tools 供引擎历史扫描器重建发现集。
    assert_eq!(res["found_tools"], json!(["TextToImage"]));
}

#[tokio::test]
async fn tool_search_selective_load() {
    let reg = registry_with(vec![
        def("browser_navigate", "Navigate browser to a URL"),
        def("browser_screenshot", "Take browser screenshot"),
    ]);
    let search = ToolSearch::new(reg);
    let res = run(&search, json!({"query": "select:browser_navigate,browser_screenshot"}))
        .await
        .unwrap();
    assert_eq!(res["mode"], "selective_load");
    assert_eq!(res["loaded_count"], 2);
    assert_eq!(res["found_tools"], json!(["browser_navigate", "browser_screenshot"]));
}

#[tokio::test]
async fn tool_search_core_tool_excluded_from_select() {
    let reg = registry_with(vec![def("browser_navigate", "navigate")]);
    let search = ToolSearch::new(reg);
    // ReadFile 是核心工具（白名单内），select 时应被跳过。
    let res = run(&search, json!({"query": "select:ReadFile"})).await.unwrap();
    assert_eq!(res["loaded_count"], 0);
}

#[tokio::test]
async fn tool_search_not_found() {
    let reg = registry_with(vec![]);
    let search = ToolSearch::new(reg);
    let res = run(&search, json!({"query": "nonexistent thing"})).await.unwrap();
    assert_eq!(res["status"], "not_found");
    // 稳定契约字段：无发现时为空数组（added_tool_names 回注依赖恒存在）。
    assert_eq!(res["found_tools"], json!([]));
}

#[tokio::test]
async fn tool_search_populates_added_tool_names() {
    let reg = registry_with(vec![
        def("TextToImage", "Generate images from text prompts"),
        def("browser_navigate", "Navigate browser to a URL"),
    ]);
    let search = ToolSearch::new(reg);
    // 关键词模式：found_tools 同步进 added_tool_names（发现回注通道）。
    let keyword = run_result(&search, json!({"query": "image generation"})).await.unwrap();
    assert_eq!(keyword.added_tool_names, vec!["TextToImage".to_string()]);
    // select 模式：精确加载名单同步进 added_tool_names。
    let select_reg = registry_with(vec![
        def("browser_navigate", "Navigate browser to a URL"),
        def("browser_screenshot", "Take browser screenshot"),
    ]);
    let select_search = ToolSearch::new(select_reg);
    let select = run_result(
        &select_search,
        json!({"query": "select:browser_navigate,browser_screenshot"}),
    )
    .await
    .unwrap();
    assert_eq!(
        select.added_tool_names,
        vec!["browser_navigate".to_string(), "browser_screenshot".to_string()]
    );
    // 无发现：空集（引擎无需回注）。
    let none = run_result(&search, json!({"query": "nonexistent thing"})).await.unwrap();
    assert_eq!(none.added_tool_names, Vec::<String>::new());
}

#[tokio::test]
async fn execute_deferred_tool_executes_non_core() {
    let reg = registry_with(vec![def("browser_navigate", "navigate")]);
    let exec = ExecuteDeferredTool::new(reg);
    let res = run(&exec, json!({"tool_name": "browser_navigate", "params": {}}))
        .await
        .unwrap();
    assert_eq!(res["status"], "success");
    assert_eq!(res["result"]["ran"], "browser_navigate");
}

#[tokio::test]
async fn execute_deferred_tool_warns_on_core() {
    let reg = registry_with(vec![]);
    let exec = ExecuteDeferredTool::new(reg);
    let res = run(&exec, json!({"tool_name": "ReadFile", "params": {}}))
        .await
        .unwrap();
    assert_eq!(res["status"], "warning");
}

#[tokio::test]
async fn tool_search_cache_reuses_deferred_defs() {
    let reg = registry_with(vec![def("browser_navigate", "navigate"), def("browser_cdp", "chrome devtools")]);
    let search = ToolSearch::new(reg);
    // 首次调用填充缓存。
    let first = search.deferred_tools();
    assert_eq!(first.len(), 2);
    // 二次调用命中缓存（指纹一致）。
    let second = search.deferred_tools();
    assert_eq!(second.len(), 2);
    assert_eq!(first.iter().map(|d| d.name.clone()).collect::<Vec<_>>(),
               second.iter().map(|d| d.name.clone()).collect::<Vec<_>>());
}

#[tokio::test]
async fn scenario_enabled_tool_excluded_from_deferred_pool() {
    // 场景启用工具（如群聊工具）虽不在全局核心名单，但已在本注册表直出，
    // 不应再进入 ToolSearch 延迟池（对齐"场景即名单"）。
    let reg = Registry::new(vec![def("SendGroupMessage", "send a message to the group")])
        .with_scenario_tools(["SendGroupMessage"]);
    let search = ToolSearch::new(Arc::new(reg));
    assert!(search.deferred_tools().is_empty());
}

#[test]
fn idf_weights_rarer_terms_higher() {
    let defs = [def("browser_navigate", "navigate browser to url"),
        def("browser_screenshot", "take browser screenshot"),
        def("TextToImage", "generate image from text")];
    let defs: Vec<ToolDefinition> = defs.iter().map(|d| d.definition()).collect();
    let idf = ToolSearchHandlerCache::compute_idf(&defs, &["browser".to_string(), "image".to_string()]);
    // "image" 比 "browser" 稀有，IDF 更高。
    assert!(idf["image"] > idf["browser"]);
}
