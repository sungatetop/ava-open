//! UI→API 工作流转换器：UI 画布格式 → `/prompt` API 格式转换（行为基准为
//! 1.20.0 版 Python 参考实现，golden 差分测试收口）。
//!
//! 模块划分：
//! - [`json`]：Python 语义辅助（str()/truthiness/宽容相等）；
//! - [`schema`]：格式判定、子图定义、object_info schema 与 INPUT_TYPES 规则；
//! - [`expand`]：子图实例内联展开与跨界链接重写；
//! - [`tracers`]：链接映射与 Reroute/GetSet/bypass 穿透追踪；
//! - [`widgets`]：`widgets_values` 槽位 → 输入名对齐（含动态组合、控制标记）；
//! - [`promoted`]：宿主持有的提升 widget 值覆盖（ADR 0009）；
//! - [`prompt`]：动态提示词 `{a|b|c}` 处理（确定性取首项，见该模块偏差说明）。
//!
//! **确定性偏差**（相对 Python）：动态提示词的 `random.choice` 固定取第一
//! 项；Python 递归超限抛 `RecursionError` 被逐节点吞掉，Rust 侧改为深度
//! 上限内原样返回（过深递归在 Rust 中不可捕获）。其余行为以 golden 差分
//! 测试（`tests/converter_golden.rs`）对齐。

mod expand;
mod json;
mod promoted;
mod prompt;
mod schema;
mod tracers;
mod widgets;

use serde_json::{json, Value};

use crate::error::ComfyError;
use expand::{expand_subgraphs, rewrite_links_for_subgraphs};
use json::{id_key, mode_is, py_str, scalar_key, truthy};
use schema::{
    collect_subgraph_defs, is_api_format, normalize_combo_values, ordered_input_names, schema_for,
};
use tracers::{
    build_link_map, collect_bypassed, collect_excluded, collect_get_set_mappings,
    collect_primitive_values, collect_reroute_sources, Tracers,
};

/// litegraph 事件模式：静音（不执行、不产输出）。
pub(crate) const MODE_MUTED: i64 = 2;
/// litegraph 事件模式：旁路（节点跳过，输入直通输出）。
pub(crate) const MODE_BYPASS: i64 = 4;
/// 仅存在于 UI 图的节点类型（UI 辅助/虚拟节点，不进入 API 图）。
pub(crate) const UI_ONLY_NODE_TYPES: [&str; 6] = [
    "Note",
    "MarkdownNote",
    "PrimitiveNode",
    "GetNode",
    "SetNode",
    "Reroute",
];
/// 子图定义内合成输入代理节点的哨兵 id。
pub(crate) const SUBGRAPH_INPUT_NODE_ID: i64 = -10;
/// 子图定义内合成输出代理节点的哨兵 id。
pub(crate) const SUBGRAPH_OUTPUT_NODE_ID: i64 = -20;

/// 将 UI 格式工作流转换为可执行的 API 格式 graph。
///
/// `object_info` 为实例 `/object_info` 响应（`{node_type: schema}`）。
/// 已是 API 格式的输入原样返回；畸形输入返回
/// [`ComfyError::InvalidWorkflow`]。单个节点的转换失败按 Python 语义
/// 跳过该节点（不中止整体），执行器会在缺失节点时报错。
pub fn ui_to_api(ui: &Value, object_info: &Value) -> Result<Value, ComfyError> {
    if is_api_format(ui) {
        return Ok(ui.clone());
    }
    if !ui.is_object() {
        return Err(ComfyError::InvalidWorkflow(
            "Workflow must be a JSON object".into(),
        ));
    }
    let has_nodes = ui.get("nodes").is_some_and(Value::is_array);
    let has_links = ui.get("links").is_some_and(Value::is_array);
    if !has_nodes || !has_links {
        return Err(ComfyError::InvalidWorkflow(
            "Workflow is missing 'nodes' or 'links' list".into(),
        ));
    }
    if !object_info.is_object() {
        return Err(ComfyError::InvalidWorkflow(
            "object_info must be a JSON object".into(),
        ));
    }

    // 借用层展开：丢弃非 dict 节点，链接原样拷贝（Python deepcopy 语义由
    // Value clone 承担，调用方输入不被修改）。
    let defs = collect_subgraph_defs(ui);
    let nodes: Vec<Value> = ui
        .get("nodes")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|n| n.is_object()).cloned().collect())
        .unwrap_or_default();
    let links: Vec<Value> = ui
        .get("links")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|l| l.is_array()).cloned().collect())
        .unwrap_or_default();

    let (mut nodes, mut links, ctx) = expand_subgraphs(nodes, links, &defs);
    links = rewrite_links_for_subgraphs(links, &ctx, &mut nodes);
    let link_map = build_link_map(&links);

    let node_by_id: std::collections::BTreeMap<String, &Value> =
        nodes.iter().map(|n| (id_key(n), n)).collect();
    let primitive_values = collect_primitive_values(&nodes);
    let bypassed = collect_bypassed(&nodes);
    let nodes_to_exclude = collect_excluded(&nodes);
    let reroute_sources = collect_reroute_sources(&nodes, &link_map);
    let (set_sources, get_vars) = collect_get_set_mappings(&nodes, &link_map);
    let tracers = Tracers {
        link_map,
        node_by_id,
        bypassed,
        reroute_sources,
        set_sources,
        get_vars,
        subgraph_ctx: ctx,
    };

    if has_group_nodes(ui) {
        tracing::warn!(
            "工作流使用旧版 group nodes（extra.groupNodes）；本转换器不展开它们，请在前端重建为子图"
        );
    }

    let mut api_prompt = serde_json::Map::new();
    for node in &nodes {
        let node_id_str = id_key(node);
        let node_type = node.get("type");
        if node_type.is_none_or(|t| !truthy(t)) {
            continue;
        }
        if mode_is(node.get("mode"), MODE_MUTED) || mode_is(node.get("mode"), MODE_BYPASS) {
            continue;
        }
        let Some(type_str) = node_type.and_then(Value::as_str) else {
            continue;
        };
        if UI_ONLY_NODE_TYPES.contains(&type_str) {
            continue;
        }
        if nodes_to_exclude.contains(&node_id_str) {
            continue;
        }
        let built = build_api_node(
            node,
            type_str,
            object_info,
            &tracers,
            &primitive_values,
            &nodes_to_exclude,
        );
        // Python 侧单个节点异常仅记日志跳过；Rust 实现全程使用安全访问器，
        // 到达此处即代表构建成功。
        api_prompt.insert(node_id_str, built);
    }

    strip_orphan_link_inputs(&mut api_prompt);
    promoted::overlay_promoted_host_values(&mut api_prompt, ui, &defs);
    Ok(Value::Object(api_prompt))
}

/// 构建单个 API 节点：链接输入经穿透追踪解析到
/// 最终上游；widget 值按 schema 声明序优先插入，链接次之，再补默认值与残差。
fn build_api_node(
    node: &Value,
    node_type: &str,
    object_info: &Value,
    tracers: &Tracers<'_>,
    primitive_values: &std::collections::BTreeMap<String, Value>,
    nodes_to_exclude: &std::collections::BTreeSet<String>,
) -> Value {
    let mut inputs = serde_json::Map::new();
    let schema = schema_for(node_type, node, object_info);
    let title = match node.as_object().is_some_and(|o| o.contains_key("title")) {
        true => node.get("title").cloned().unwrap_or(Value::Null),
        false => {
            let display = schema
                .and_then(|s| s.get("display_name"))
                .filter(|d| truthy(d))
                .cloned()
                .unwrap_or_else(|| Value::String(node_type.to_string()));
            display
        }
    };

    let mut link_inputs: std::collections::BTreeMap<String, Value> =
        std::collections::BTreeMap::new();
    let mut primitive_inputs: std::collections::BTreeMap<String, Value> =
        std::collections::BTreeMap::new();
    for inp in node
        .get("inputs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if !inp.is_object() {
            continue;
        }
        let Some(input_name) = inp.get("name").filter(|n| truthy(n)).map(scalar_key) else {
            continue;
        };
        let Some(link_id) = inp.get("link").and_then(json::as_int) else {
            continue;
        };
        let Some(ld) = tracers.link_map.get(&link_id) else {
            continue;
        };
        let mut actual = (ld.source_id.clone(), ld.source_slot.clone());
        actual = tracers.trace_get_set(actual.0, actual.1);
        actual = tracers.trace_reroute(actual.0, actual.1);
        if tracers.bypassed.contains(&py_str(Some(&actual.0))) {
            actual = tracers.trace_bypassed(actual.0, actual.1);
            if tracers.bypassed.contains(&py_str(Some(&actual.0))) {
                // 找不到非 bypass 源 —— 交由 widget 默认值兜底。
                continue;
            }
        }
        // bypass 源自身可能又指向 GetNode 或 Reroute。
        actual = tracers.trace_get_set(actual.0, actual.1);
        actual = tracers.trace_reroute(actual.0, actual.1);
        // 追踪中跨越子图边界时落到内部节点。
        let (resolved_id, resolved_slot) = expand::resolve_subgraph_output(
            &py_str(Some(&actual.0)),
            &actual.1,
            &tracers.subgraph_ctx,
            0,
        );
        let actual_id_str = scalar_key(&resolved_id);
        if let Some(value) = primitive_values.get(&actual_id_str) {
            primitive_inputs.insert(input_name, widgets::wrap_widget_value(value));
        } else if nodes_to_exclude.contains(&actual_id_str)
            || tracers.bypassed.contains(&actual_id_str)
        {
            continue;
        } else {
            link_inputs.insert(input_name, json!([actual_id_str, resolved_slot]));
        }
    }

    let widget_inputs = widgets::collect_widget_inputs(node, node_type, object_info, &link_inputs);
    let default_inputs =
        widgets::collect_default_inputs(schema, &widget_inputs, &primitive_inputs, &link_inputs);

    let ordered = ordered_input_names(node_type, node, object_info);
    if !ordered.is_empty() {
        // 先按声明序插入 widget 类值，再插链接输入（「导出 (API)」格式的输出序）。
        for name in &ordered {
            if let Some(value) = widget_inputs.get(name) {
                inputs.insert(name.clone(), value.clone());
            } else if let Some(value) = primitive_inputs.get(name) {
                inputs.insert(name.clone(), value.clone());
            } else if let Some(value) = default_inputs.get(name) {
                inputs.insert(name.clone(), value.clone());
            }
        }
        for name in &ordered {
            if let Some(value) = link_inputs.get(name) {
                inputs.entry(name.clone()).or_insert_with(|| value.clone());
            }
        }
    }
    // 无声明序的输入仍然输出（保留数据）。
    for source in [
        &widget_inputs,
        &primitive_inputs,
        &default_inputs,
        &link_inputs,
    ] {
        for (key, value) in source {
            inputs.entry(key.clone()).or_insert_with(|| value.clone());
        }
    }

    normalize_combo_values(schema, &mut inputs);
    json!({
        "inputs": Value::Object(inputs),
        "class_type": node_type,
        "_meta": {"title": title},
    })
}

/// 丢弃引用了未输出节点的链接输入。
fn strip_orphan_link_inputs(api_prompt: &mut serde_json::Map<String, Value>) {
    let keys: Vec<String> = api_prompt.keys().cloned().collect();
    for node in api_prompt.values_mut() {
        let Some(inputs) = node.get_mut("inputs").and_then(Value::as_object_mut) else {
            continue;
        };
        let orphans: Vec<String> = inputs
            .iter()
            .filter(|(_, value)| {
                value.as_array().is_some_and(|a| {
                    a.len() == 2
                        && a[0].is_string()
                        && !keys
                            .iter()
                            .any(|k| k.as_str() == a[0].as_str().unwrap_or_default())
                })
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in orphans {
            inputs.remove(&name);
        }
    }
}

/// 旧版 group nodes 检测。
fn has_group_nodes(workflow: &Value) -> bool {
    let extra_groups = workflow
        .get("extra")
        .and_then(|e| e.get("groupNodes"))
        .and_then(Value::as_object)
        .is_some_and(|g| !g.is_empty());
    if extra_groups {
        return true;
    }
    workflow
        .get("nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|n| n.is_object())
        .any(|n| {
            n.get("type")
                .and_then(Value::as_str)
                .is_some_and(|t| t.starts_with("workflow>") || t.starts_with("workflow/"))
        })
}
