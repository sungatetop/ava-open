//! `registry` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use ava_providers::ToolDefinition;
use tokio_util::sync::CancellationToken;

use super::*;

/// 最小工具桩（只参与注册表结构断言，不执行）。
struct StubTool(&'static str);

impl AgentTool for StubTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.0.to_string(),
            description: None,
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        meta(false)
    }

    fn execute(
        &self,
        _call: &ava_providers::ToolCall,
        _cancel: &CancellationToken,
        _update: ava_harness::tool::ToolProgressFn,
    ) -> futures_util::future::BoxFuture<
        '_,
        Result<ava_harness::tool::AgentToolResult, ava_harness::tool::ToolFailure>,
    > {
        Box::pin(async { Ok(ava_harness::tool::AgentToolResult::text("")) })
    }
}

fn meta(requires_approval: bool) -> ToolMetadata {
    ToolMetadata {
        risk_level: "low".to_string(),
        requires_approval,
        category: "test".to_string(),
    }
}

fn register(registry: &mut ToolRegistry, name: &'static str, source: ToolSource) {
    registry.register(Arc::new(StubTool(name)), source);
}

fn names_of(tools: &[Arc<dyn AgentTool>]) -> Vec<String> {
    tools.iter().map(|t| t.definition().name).collect()
}

/// 带 prompt 贡献的工具桩（tool_infos 断言 snippet 透传；定义自带描述）。
struct SnippetTool(StubTool);

impl AgentTool for SnippetTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.0 .0.to_string(),
            description: Some("snippet stub".into()),
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    fn prompt_snippet(&self) -> Option<String> {
        Some("Do snippet things".into())
    }

    fn execute(
        &self,
        call: &ava_providers::ToolCall,
        cancel: &CancellationToken,
        update: ava_harness::tool::ToolProgressFn,
    ) -> futures_util::future::BoxFuture<
        '_,
        Result<ava_harness::tool::AgentToolResult, ava_harness::tool::ToolFailure>,
    > {
        self.0.execute(call, cancel, update)
    }
}

/// 需审批元数据覆盖桩（metadata 端口派生自 [`AgentTool::metadata`]）。
struct ApprovalTool(StubTool);

impl AgentTool for ApprovalTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.0 .0.to_string(),
            description: None,
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        meta(true)
    }

    fn execute(
        &self,
        call: &ava_providers::ToolCall,
        cancel: &CancellationToken,
        update: ava_harness::tool::ToolProgressFn,
    ) -> futures_util::future::BoxFuture<
        '_,
        Result<ava_harness::tool::AgentToolResult, ava_harness::tool::ToolFailure>,
    > {
        self.0.execute(call, cancel, update)
    }
}

#[test]
fn tool_infos_cover_full_registry_with_prompt_contributions() {
    let mut registry = ToolRegistry::default();
    register(&mut registry, "ReadFile", ToolSource::Builtin);
    registry.register(Arc::new(SnippetTool(StubTool("Snippy"))), ToolSource::Extra);
    let infos = registry.tool_infos();
    assert_eq!(infos.len(), 2);
    assert_eq!(infos[0].name, "ReadFile");
    assert_eq!(infos[0].description, None);
    assert_eq!(infos[0].snippet, None);
    assert_eq!(infos[0].source, ToolSource::Builtin);
    assert_eq!(infos[1].name, "Snippy");
    assert_eq!(infos[1].description.as_deref(), Some("snippet stub"));
    assert_eq!(infos[1].snippet.as_deref(), Some("Do snippet things"));
    assert_eq!(infos[1].source, ToolSource::Extra);
}

#[test]
fn register_preserves_insertion_order() {
    let mut registry = ToolRegistry::default();
    register(&mut registry, "ReadFile", ToolSource::Builtin);
    register(&mut registry, "WebFetch", ToolSource::Production);
    register(&mut registry, "StubExtra", ToolSource::Extra);
    assert_eq!(registry.names(), vec!["ReadFile", "WebFetch", "StubExtra"]);
}

#[test]
fn register_same_name_overwrites_keeping_position() {
    let mut registry = ToolRegistry::default();
    register(&mut registry, "ReadFile", ToolSource::Builtin);
    register(&mut registry, "WebFetch", ToolSource::Production);
    // 同名后写覆盖（Mcp 覆盖 Builtin），保持原插入位。
    register(&mut registry, "ReadFile", ToolSource::Mcp);
    assert_eq!(registry.names(), vec!["ReadFile", "WebFetch"]);
    let entry = registry.get("ReadFile").expect("entry");
    assert_eq!(entry.source, ToolSource::Mcp);
    // 覆盖后全量快照去重。
    assert_eq!(names_of(&registry.snapshot()), vec!["ReadFile", "WebFetch"]);
}

#[test]
fn get_and_metadata_roundtrip() {
    let mut registry = ToolRegistry::default();
    registry.register(
        Arc::new(ApprovalTool(StubTool("ReadFile"))),
        ToolSource::Builtin,
    );
    let entry = registry.get("ReadFile").expect("entry");
    assert!(entry.metadata.requires_approval);
    assert_eq!(entry.metadata.risk_level, "low");
    assert!(registry.get("Ghost").is_none());
}

#[test]
fn resolve_active_without_names_returns_full_set_in_order() {
    let mut registry = ToolRegistry::default();
    register(&mut registry, "ReadFile", ToolSource::Builtin);
    register(&mut registry, "WebFetch", ToolSource::Production);
    let active = registry.resolve_active(None, None, &HashSet::new());
    assert_eq!(names_of(&active), vec!["ReadFile", "WebFetch"]);
}

#[test]
fn resolve_active_ignores_unknown_names() {
    let mut registry = ToolRegistry::default();
    register(&mut registry, "ReadFile", ToolSource::Builtin);
    let names = vec!["ReadFile".to_string(), "Ghost".to_string()];
    let active = registry.resolve_active(Some(&names), None, &HashSet::new());
    assert_eq!(names_of(&active), vec!["ReadFile"]);
}

#[test]
fn resolve_active_applies_allowed_and_excluded_gating() {
    let mut registry = ToolRegistry::default();
    register(&mut registry, "ReadFile", ToolSource::Builtin);
    register(&mut registry, "WebFetch", ToolSource::Production);
    register(&mut registry, "StubExtra", ToolSource::Extra);

    // 白名单：仅命中者生效。
    let allowed: HashSet<String> = ["ReadFile".to_string(), "Ghost".to_string()].into();
    let active = registry.resolve_active(None, Some(&allowed), &HashSet::new());
    assert_eq!(names_of(&active), vec!["ReadFile"]);

    // 黑名单：命中者剔除。
    let excluded: HashSet<String> = ["WebFetch".to_string()].into();
    let active = registry.resolve_active(None, None, &excluded);
    assert_eq!(names_of(&active), vec!["ReadFile", "StubExtra"]);

    // 门控叠加按名选集：白名单与选集取交集。
    let names = vec!["ReadFile".to_string(), "WebFetch".to_string()];
    let active = registry.resolve_active(Some(&names), Some(&allowed), &excluded);
    assert_eq!(names_of(&active), vec!["ReadFile"]);
}

#[test]
fn merge_dynamic_selection_unions_dynamic_sources() {
    let mut registry = ToolRegistry::default();
    register(&mut registry, "ReadFile", ToolSource::Builtin);
    register(&mut registry, "mcp_foo", ToolSource::Mcp);
    register(&mut registry, "plugin_bar", ToolSource::Plugin);
    register(&mut registry, "WebFetch", ToolSource::Production);
    let names = vec!["ReadFile".to_string()];
    // 选集在前保持原序，动态源（Mcp/Plugin）按注册表序去重追加；
    // Builtin/Production 等非动态源不并入。
    assert_eq!(
        registry.merge_dynamic_selection(&names),
        vec![
            "ReadFile".to_string(),
            "mcp_foo".to_string(),
            "plugin_bar".to_string()
        ]
    );
}

#[test]
fn merge_dynamic_selection_dedups_existing_dynamic_names() {
    let mut registry = ToolRegistry::default();
    register(&mut registry, "mcp_foo", ToolSource::Mcp);
    let names = vec!["mcp_foo".to_string(), "ReadFile".to_string()];
    // 选集已含动态名时不重复追加（未知名保留原样，resolve_active 再过滤）。
    assert_eq!(
        registry.merge_dynamic_selection(&names),
        vec!["mcp_foo".to_string(), "ReadFile".to_string()]
    );
}
