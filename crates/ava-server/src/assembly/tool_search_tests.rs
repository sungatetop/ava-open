//! `tool_search` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::collections::HashSet;
use std::sync::Arc;

use super::*;
use ava_harness::message::{AgentMessage, ToolResultMessage};
use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_providers::types::{ToolCall, ToolDefinition};
use ava_providers::ContentBlock;
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

/// 最小 AgentTool 桩（定义 + 元数据 + 空执行）。
fn dummy(name: &str) -> Arc<dyn AgentTool> {
    struct Dummy {
        name: String,
    }
    impl AgentTool for Dummy {
        fn definition(&self) -> ToolDefinition {
            ToolDefinition {
                name: self.name.clone(),
                description: Some(format!("{} stub description", self.name)),
                input_schema: serde_json::json!({"type": "object"}),
            }
        }
        fn metadata(&self) -> ava_harness::tools::ToolMetadata {
            ava_harness::tools::ToolMetadata {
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
            Box::pin(async move {
                Ok(AgentToolResult {
                    content: vec![ContentBlock::Text { text: name.clone() }],
                    details: serde_json::json!({ "ran": name }),
                    terminate: false,
                    added_tool_names: Vec::new(),
                })
            })
        }
    }
    Arc::new(Dummy {
        name: name.to_string(),
    })
}

fn registry_with(tools: Vec<Arc<dyn AgentTool>>) -> AssemblyToolRegistry {
    let mut registry = AssemblyToolRegistry::default();
    for tool in tools {
        registry.register(tool, ToolSource::Extra);
    }
    registry
}

fn tool_result(added: &[&str]) -> AgentMessage {
    AgentMessage::ToolResult(ToolResultMessage {
        tool_call_id: "t1".into(),
        tool_name: "ToolSearch".into(),
        content: vec![ContentBlock::Text { text: "{}".into() }],
        details: serde_json::json!({}),
        is_error: false,
        added_tool_names: added.iter().map(|n| (*n).to_string()).collect(),
    })
}

#[test]
fn collect_discovered_from_history_unions_added_names() {
    let messages = vec![
        AgentMessage::user_text("hi"),
        tool_result(&["TextToImage", "PdfRead"]),
        tool_result(&["PdfRead", "browser_navigate"]),
        AgentMessage::user_text("go on"),
    ];
    // 并集去重 + BTreeSet 稳定序（跨会话重放一致）；非 ToolResult 消息忽略。
    assert_eq!(
        collect_discovered_from_history(&messages),
        vec![
            "PdfRead".to_string(),
            "TextToImage".to_string(),
            "browser_navigate".to_string()
        ]
    );
    assert_eq!(collect_discovered_from_history(&[]), Vec::<String>::new());
}

#[test]
fn sort_direct_prefix_core_registration_order_then_rest_by_name() {
    // 注册序：EditFile(core) → Zeta → ReadFile(core) → Alpha → Mid。
    let active: Vec<Arc<dyn AgentTool>> = vec![
        dummy("EditFile"),
        dummy("Zeta"),
        dummy("ReadFile"),
        dummy("Alpha"),
        dummy("Mid"),
    ];
    let names: Vec<String> = sort_direct_prefix(active)
        .iter()
        .map(|t| t.definition().name)
        .collect();
    // core 连续前缀（注册序保留：EditFile 在 ReadFile 前）+ 其余按名排序。
    assert_eq!(
        names,
        vec![
            "EditFile".to_string(),
            "ReadFile".to_string(),
            "Alpha".to_string(),
            "Mid".to_string(),
            "Zeta".to_string()
        ]
    );
}

#[test]
fn sort_direct_prefix_preserves_partition_stability() {
    // 仅非 core：纯按名排序（无 core 时前缀为空）。
    let active: Vec<Arc<dyn AgentTool>> = vec![dummy("B"), dummy("A"), dummy("C")];
    let names: Vec<String> = sort_direct_prefix(active)
        .iter()
        .map(|t| t.definition().name)
        .collect();
    assert_eq!(
        names,
        vec!["A".to_string(), "B".to_string(), "C".to_string()]
    );
}

#[test]
fn expand_direct_selection_unions_core_mcp_and_discovered() {
    let mut registry = registry_with(vec![
        dummy("RandomTool"),
        dummy("McpOne"),
        dummy("ReadFile"),
    ]);
    // 覆盖来源为 MCP（直出豁免源）。
    registry.register(dummy("McpOne"), ToolSource::Mcp);
    let discovered = Arc::new(DiscoveredTools::new());
    discovered.insert_all(&["TextToImage".to_string()]);
    let names = expand_direct_selection(&registry, Some(&["ExplicitOne".to_string()]), &discovered);
    assert!(
        names.contains(&"ReadFile".to_string()),
        "core 名单成员应直出"
    );
    assert!(names.contains(&"McpOne".to_string()), "MCP 源应豁免直出");
    assert!(names.contains(&"TextToImage".to_string()), "已发现应直出");
    assert!(names.contains(&"ExplicitOne".to_string()), "显式选集应直出");
    assert!(
        !names.contains(&"RandomTool".to_string()),
        "非豁免工具应进延迟池"
    );
    assert!(registry.is_dynamic_source("McpOne"));
    assert!(!registry.is_dynamic_source("RandomTool"));
}

#[test]
fn registry_view_is_direct_dynamic_with_discovered() {
    let registry = registry_with(vec![dummy("RandomTool")]);
    let discovered = Arc::new(DiscoveredTools::new());
    let view = RegistryView::new(
        registry.snapshot(),
        vec!["McpOne".to_string()],
        Arc::clone(&discovered),
        None,
        Default::default(),
    );
    assert!(view.is_direct("ReadFile"), "core 名单成员直出");
    assert!(view.is_direct("McpOne"), "豁免基集直出");
    assert!(!view.is_direct("TextToImage"), "未发现前不直出");
    discovered.insert_all(&["TextToImage".to_string()]);
    assert!(view.is_direct("TextToImage"), "发现后动态直出（语料收窄）");
    assert!(!view.is_direct("RandomTool"));
}

#[test]
fn registry_view_schemas_respect_gating() {
    let registry = registry_with(vec![dummy("AlphaTool"), dummy("BetaTool")]);
    let excluded: HashSet<String> = ["BetaTool".to_string()].into();
    let view = RegistryView::new(
        registry.snapshot(),
        vec![],
        Arc::new(DiscoveredTools::new()),
        None,
        excluded,
    );
    let names: Vec<String> = view.schemas().into_iter().map(|d| d.name).collect();
    assert_eq!(names, vec!["AlphaTool".to_string()]);
    assert!(
        view.find_by_name("BetaTool").is_none(),
        "被排除工具语料不可见"
    );
    assert!(view.metadata("BetaTool").is_none());
}

#[tokio::test]
async fn registry_view_execute_denies_excluded_and_delegates_allowed() {
    let registry = registry_with(vec![dummy("AlphaTool"), dummy("BetaTool")]);
    let excluded: HashSet<String> = ["BetaTool".to_string()].into();
    let view = RegistryView::new(
        registry.snapshot(),
        vec![],
        Arc::new(DiscoveredTools::new()),
        None,
        excluded,
    );
    // 门控双保险：disallowed 工具执行拒绝（防经代理绕过）。
    let denied = view.execute("BetaTool", serde_json::json!({})).await;
    assert!(denied.is_err());
    let ok = view
        .execute("AlphaTool", serde_json::json!({}))
        .await
        .unwrap();
    assert_eq!(ok["ran"], "AlphaTool");
}

#[tokio::test]
async fn apply_mode_off_keeps_registry_unmeta_and_selection_passthrough() {
    let mut registry = registry_with(vec![dummy("RandomTool")]);
    let discovered = Arc::new(DiscoveredTools::new());
    let (selection, deferred_active) = apply_tool_search_mode(
        &mut registry,
        ToolSearchMode::Off,
        None,
        &discovered,
        None,
        &Default::default(),
        200_000,
    );
    assert_eq!(selection, None, "Off 保持 None = 全集受门控语义");
    assert!(!deferred_active, "Off 不注入发现指引");
    assert!(registry.get("ToolSearch").is_none(), "Off 不注册元工具");
}

#[tokio::test]
async fn apply_mode_always_registers_meta_and_expands_selection() {
    let mut registry = registry_with(vec![dummy("RandomTool"), dummy("McpOne")]);
    registry.register(dummy("McpOne"), ToolSource::Plugin);
    let discovered = Arc::new(DiscoveredTools::new());
    let (selection, deferred_active) = apply_tool_search_mode(
        &mut registry,
        ToolSearchMode::Always,
        None,
        &discovered,
        None,
        &Default::default(),
        200_000,
    );
    let selection = selection.expect("Always 必产出选集");
    assert!(deferred_active, "Always 延迟池生效（发现指引注入）");
    assert!(selection.contains(&"ToolSearch".to_string()));
    assert!(selection.contains(&"ExecuteDeferredTool".to_string()));
    assert!(
        selection.contains(&"McpOne".to_string()),
        "插件 MCP 源豁免直出"
    );
    assert!(
        !selection.contains(&"RandomTool".to_string()),
        "非豁免工具延迟化"
    );
    assert!(registry.get("ToolSearch").is_some());
    assert!(registry.get("ExecuteDeferredTool").is_some());
    // 元工具必须在 core 名单（选集扩展依赖；漂移即测试失败）。
    for name in META_TOOL_NAMES {
        assert!(
            ava_harness::tools::is_core_tool(name),
            "{name} 应在 core 名单内"
        );
    }
}

#[tokio::test]
async fn apply_mode_auto_under_threshold_exposes_everything() {
    let mut registry = registry_with(vec![dummy("RandomTool"), dummy("McpOne")]);
    registry.register(dummy("McpOne"), ToolSource::Plugin);
    let discovered = Arc::new(DiscoveredTools::new());
    // 大窗口 + 高百分比 → 延迟池远低于阈值 → 全量直出。
    let (selection, deferred_active) = apply_tool_search_mode(
        &mut registry,
        ToolSearchMode::Auto { percent: 100 },
        None,
        &discovered,
        None,
        &Default::default(),
        200_000,
    );
    let selection = selection.expect("Auto 必产出选集");
    assert!(!deferred_active, "低于阈值不注入发现指引");
    assert!(
        selection.contains(&"RandomTool".to_string()),
        "低于阈值全量直出"
    );
    assert!(
        selection.contains(&"ToolSearch".to_string()),
        "元工具照常下发"
    );
    assert!(registry.get("ToolSearch").is_some());
}

#[tokio::test]
async fn apply_mode_auto_over_threshold_behaves_like_always() {
    let mut registry = registry_with(vec![dummy("RandomTool"), dummy("McpOne")]);
    registry.register(dummy("McpOne"), ToolSource::Plugin);
    let discovered = Arc::new(DiscoveredTools::new());
    // 零窗口阈值（context_window=0 → threshold=0，延迟池非空必超）→ 同 Always。
    let (selection, deferred_active) = apply_tool_search_mode(
        &mut registry,
        ToolSearchMode::Auto { percent: 10 },
        None,
        &discovered,
        None,
        &Default::default(),
        0,
    );
    let selection = selection.expect("Auto 必产出选集");
    assert!(deferred_active, "超阈值发现指引注入");
    assert!(
        !selection.contains(&"RandomTool".to_string()),
        "超阈值非豁免工具延迟化"
    );
    assert!(selection.contains(&"ToolSearch".to_string()));
    assert!(
        selection.contains(&"McpOne".to_string()),
        "插件 MCP 源仍豁免直出"
    );
}

#[test]
fn deferred_pool_tokens_counts_non_exempt_definitions() {
    // RandomTool 非 core 非 MCP：唯一进池项；ReadFile(core)/McpOne(源豁免)不计。
    let mut registry = registry_with(vec![
        dummy("RandomTool"),
        dummy("McpOne"),
        dummy("ReadFile"),
    ]);
    registry.register(dummy("McpOne"), ToolSource::Mcp);
    let discovered = Arc::new(DiscoveredTools::new());
    let none: Vec<String> = Vec::new();
    let tokens = deferred_pool_tokens(&registry, Some(&none), &discovered);
    assert!(tokens > 0, "非豁免工具应计 token");
    // 与手工字符估算一致：name + description + schema JSON，×2/5。
    let definition = registry.get("RandomTool").unwrap().tool.definition();
    let schema = serde_json::to_string(&definition.input_schema).unwrap();
    let expected = (definition.name.len()
        + definition.description.as_deref().map(str::len).unwrap_or(0)
        + schema.len())
        * 2
        / 5;
    assert_eq!(tokens, expected);
    // 已发现工具不再计入延迟池（发现后语料收窄的 token 口径一致）。
    let discovered2 = Arc::new(DiscoveredTools::new());
    discovered2.insert_all(&["RandomTool".to_string()]);
    assert_eq!(
        deferred_pool_tokens(&registry, Some(&none), &discovered2),
        0
    );
}
