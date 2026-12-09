//! 图模板引擎（对齐 Dify/graphon 变量引用语义）。
//!
//! 两层语法：
//! - `{{#node_id.var#}}`（Dify `variable_template_parser` 同构）：从变量池按
//!   `node_id → var → 嵌套字段` 取值；未命中保留字面量（Dify convert_template 行为）。
//! - `{{name}}`（命名占位符）：Agent 节点显式变量选择器（`AgentNodeConfig.variables`）
//!   注入值后按名替换，对应 Dify 的 `VariableSelector { variable, value_selector }`。
//!
//! 变量池快照 = `RunState.node_outputs`（node_id → 节点完整输出 map），与 Dify
//! 「节点完成后 `_store_node_outputs` 写池」的时序语义一致。

use std::collections::HashMap;
use std::sync::LazyLock;

use serde_json::Value;

/// `{{#node_id.var(.attr)*#}}` 图变量引用（对齐 Dify `VARIABLE_PATTERN`，放宽段长）。
pub const GRAPH_VAR_PATTERN: &str = r"\{\{#([a-zA-Z0-9_]{1,64}(?:\.[a-zA-Z0-9_]{1,30}){1,10})#\}\}";

/// 图变量引用正则（进程内编译一次；模式为常量，非法时按无正则降级为字面量透传）。
static GRAPH_VAR_RE: LazyLock<Option<regex::Regex>> =
    LazyLock::new(|| regex::Regex::new(GRAPH_VAR_PATTERN).ok());

/// `{{#a.b.c#}}` → 从池中 `a` 节点输出按 `b.c` 链式下钻取值；未命中返回 `None`。
pub fn resolve_graph_value(pool: &HashMap<String, Value>, path: &str) -> Option<Value> {
    let mut parts = path.split('.');
    let node_id = parts.next()?;
    let mut current = pool.get(node_id)?.clone();
    for attr in parts {
        current = current.get(attr)?.clone();
    }
    Some(current)
}

/// 值 → 文本：字符串去引号直取，其余 JSON 序列化（对齐 Dify Segment 文本化）。
fn value_to_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// 渲染图模板：`{{#node.var#}}` 引用从池取值，未命中保留字面量（防死循环推进策略同原实现）。
pub fn render_graph_template(template: &str, pool: &HashMap<String, Value>) -> String {
    let Some(re) = GRAPH_VAR_RE.as_ref() else {
        return template.to_string();
    };
    let mut result = template.to_string();
    let mut search_from = 0usize;
    while let Some(cap) = re.captures_at(&result, search_from) {
        let Some(whole) = cap.get(0) else { break };
        let Some(path) = cap.get(1) else { break };
        let replacement = resolve_graph_value(pool, path.as_str())
            .map(|v| value_to_text(&v))
            .unwrap_or_else(|| whole.as_str().to_string());
        let start = whole.start();
        let end = whole.end();
        result.replace_range(start..end, &replacement);
        search_from = start + replacement.len();
    }
    result
}

/// 替换命名占位符 `{{name}}`（显式变量选择器注入）。值不存在时保留占位符。
pub fn replace_named_placeholders(template: &str, values: &HashMap<String, String>) -> String {
    let mut result = template.to_string();
    for (name, value) in values {
        let ph = format!("{{{{{name}}}}}");
        if result.contains(&ph) {
            result = result.replace(&ph, value);
        }
    }
    result
}

/// 是否包含图变量引用（决定走 Dify 显式语义还是旧策略链）。
pub fn has_graph_refs(template: &str) -> bool {
    template.contains("{{#")
}

#[cfg(test)]
#[path = "template_tests.rs"]
mod tests;
