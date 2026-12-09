//! 节点内 `{{path.field}}` 模板渲染辅助（Http/Error 等节点消费）。
//!
//! 与图级模板引擎（`orchestration::template` 的 `{{#node.var#}}` 变量池引用）
//! 分工：这里渲染的是节点输入对象内的点号路径（如 `{{input.user_id}}`），
//! 找不到路径时保留字面量。

use serde_json::Value;

/// 替换字符串中的 `{{path.to.field}}` 模板变量；找不到路径时保留原字面量。
pub(crate) fn render_template(template: &str, context: &Value) -> String {
    let mut result = template.to_string();
    let mut search_from = 0usize;
    while let Some(rel_start) = result[search_from..].find("{{") {
        let start = search_from + rel_start;
        let Some(end_rel) = result[start..].find("}}") else {
            break;
        };
        let end = start + end_rel;
        let path = result[start + 2..end].trim();
        let literal = result[start..end + 2].to_string();
        let replacement = resolve_path(context, path)
            .map(|v| match v {
                Value::String(s) => s,
                other => other.to_string(),
            })
            .unwrap_or(literal);
        result.replace_range(start..end + 2, &replacement);
        // 推进扫描位置，避免未解析模板（字面量保留）导致死循环。
        search_from = start + replacement.len();
    }
    result
}

/// 对 Value 递归应用模板渲染（仅字符串字段替换）。
pub(crate) fn render_template_value(value: &Value, context: &Value) -> Value {
    match value {
        Value::String(s) => Value::String(render_template(s, context)),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), render_template_value(v, context)))
                .collect(),
        ),
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(|v| render_template_value(v, context))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// 解析点号路径（如 `input.user_id`）从 JSON Value 中取值。
fn resolve_path(root: &Value, path: &str) -> Option<Value> {
    let mut current = root;
    for part in path.split('.') {
        if part == "input" {
            // root 自身即 input 对象时进入，否则跳过该前缀。
            if let Some(inner) = root.get("input") {
                current = inner;
            }
            continue;
        }
        current = current.get(part)?;
    }
    Some(current.clone())
}

#[cfg(test)]
#[path = "templates_tests.rs"]
mod tests;
