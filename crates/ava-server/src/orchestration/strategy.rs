//! 节点输入处理策略。
//!
//! 三级策略链处理「节点 prompt 模板 + 上游输入」→ 最终提示词：
//! 1. 隐式上下文注入（新优先）：把上游各节点的输出以「[来自 X 的汇报]」聚合注入。
//! 2. 占位符替换：`{{key}}` 替换输入键名。
//! 3. 自动追加：无占位符命中时把输入内容追加到 prompt 之后。

use serde_json::Value;

/// 隐式上下文注入：聚合上游节点输出为汇报上下文。
fn implicit_injection(prompt: &str, input: &Value) -> (String, bool) {
    let Some(obj) = input.as_object() else {
        return (prompt.to_string(), false);
    };
    let inputs = obj.get("inputs").and_then(|v| v.as_object());
    let meta = obj
        .get("__meta")
        .and_then(|v| v.as_object())
        .and_then(|m| m.get("nodes"))
        .and_then(|n| n.as_object());
    let (Some(inputs_map), Some(meta_map)) = (inputs, meta) else {
        return (prompt.to_string(), false);
    };

    let mut context_parts = Vec::new();
    for (node_id, content) in inputs_map {
        if let Some(node_info) = meta_map.get(node_id).and_then(|v| v.as_object()) {
            let label = node_info
                .get("label")
                .and_then(|v| v.as_str())
                .unwrap_or("未知节点");
            let content_str = if content.is_string() {
                content.as_str().unwrap_or_default().to_string()
            } else {
                serde_json::to_string_pretty(content).unwrap_or_default()
            };
            context_parts.push(format!("[来自 {label} 的汇报]:\n{content_str}"));
        }
    }
    if context_parts.is_empty() {
        return (prompt.to_string(), false);
    }
    let aggregated = context_parts.join("\n\n");
    let final_prompt = if prompt.is_empty() {
        aggregated
    } else {
        format!("{prompt}\n\n以下是关联节点的汇报内容：\n\n{aggregated}")
    };
    (final_prompt, true)
}

/// 占位符替换：`{{key}}` → 输入对象同名键值。
fn placeholder(prompt: &str, input: &Value) -> (String, bool) {
    let mut final_prompt = prompt.to_string();
    let mut replaced = false;
    if let Value::Object(map) = input {
        for (key, val) in map {
            let ph = format!("{{{{{key}}}}}");
            let val_str = if val.is_string() {
                val.as_str().unwrap_or_default().to_string()
            } else {
                val.to_string()
            };
            if final_prompt.contains(&ph) {
                final_prompt = final_prompt.replace(&ph, &val_str);
                replaced = true;
            }
        }
    }
    (final_prompt, replaced)
}

/// 自动追加：输入内容追加到 prompt（prompt 为空时直接用输入）。
fn auto_append(prompt: &str, input: &Value) -> String {
    if input.is_null() {
        return prompt.to_string();
    }
    let input_str = if input.is_string() {
        input.as_str().unwrap_or_default().to_string()
    } else if let Some(map) = input.as_object() {
        if let Some(p) = map.get("content").and_then(|v| v.as_str()) {
            p.to_string()
        } else if let Some(p) = map.get("prompt").and_then(|v| v.as_str()) {
            p.to_string()
        } else if let Some(p) = map.get("text").and_then(|v| v.as_str()) {
            p.to_string()
        } else {
            let filtered: serde_json::Map<String, Value> = map
                .iter()
                .filter(|(k, _)| k.as_str() != "kb_ids")
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            if filtered.is_empty() {
                String::new()
            } else {
                serde_json::to_string_pretty(&Value::Object(filtered)).unwrap_or_default()
            }
        }
    } else {
        serde_json::to_string_pretty(input).unwrap_or_default()
    };
    if input_str.is_empty() {
        return prompt.to_string();
    }
    if prompt.is_empty() {
        input_str
    } else {
        format!("{prompt}\n\n输入内容：\n{input_str}")
    }
}

/// 输入处理器：策略链（隐式注入 → 占位符 → 自动追加）。
#[derive(Default)]
pub struct InputProcessor;

impl InputProcessor {
    pub fn new() -> Self {
        Self
    }

    /// 处理节点 prompt 模板与上游输入，产出最终提示词。
    pub fn process(&self, prompt: &str, input: &Value) -> String {
        // 1. 隐式上下文注入优先。
        let (after_implicit, injected) = implicit_injection(prompt, input);
        if injected {
            return after_implicit;
        }

        // 2. 展平 inputs 包装（{inputs: {node_id: output}}）后做占位符替换。
        let flat_input = if let Some(obj) = input.as_object() {
            obj.get("inputs").cloned().unwrap_or_else(|| input.clone())
        } else {
            input.clone()
        };
        let (after_placeholders, replaced) = placeholder(prompt, &flat_input);

        // 3. 无占位符命中或 prompt 为空时自动追加。
        if !replaced || prompt.is_empty() {
            auto_append(&after_placeholders, &flat_input)
        } else {
            after_placeholders
        }
    }
}

#[cfg(test)]
#[path = "strategy_tests.rs"]
mod tests;
