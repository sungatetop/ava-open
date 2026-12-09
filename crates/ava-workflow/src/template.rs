//! 模板求值（纯函数，确定性核心）。
//!
//! 占位符 `{{path}}`：路径首段为绑定键（`args`、步骤 id、`prev`、`item`），
//! 其余段逐级导航 JSON（对象字段 / 数组下标）。字符串原样插入，其余值以紧凑 JSON
//! 文本插入，`Null` 插入空串。路径缺失或导航进标量内部 → [`WorkflowError::Template`]
//! （确定性失败）。无转义机制：模板文本中不应出现字面 `{{`。

use serde_json::Value;
use std::collections::BTreeMap;

use crate::errors::WorkflowError;

/// 求值 `template` 中的全部 `{{path}}` 占位符。
///
/// `outputs` 为已注册输出表；`extra` 为调用点附加绑定（如 `prev` / `item`），
/// 优先于 `outputs` 命中。`step` 仅用于错误定位展示。
pub fn render(
    template: &str,
    outputs: &serde_json::Map<String, Value>,
    extra: &BTreeMap<String, Value>,
    step: &str,
) -> Result<String, WorkflowError> {
    let mut rendered = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        rendered.push_str(&rest[..start]);
        let after = &rest[start + "{{".len()..];
        let end = after.find("}}").ok_or_else(|| WorkflowError::Template {
            step: step.to_string(),
            message: "unclosed `{{` in template".to_string(),
        })?;
        let path = after[..end].trim();
        let value = resolve(path, outputs, extra).map_err(|message| WorkflowError::Template {
            step: step.to_string(),
            message,
        })?;
        push_value(&mut rendered, &value);
        rest = &after[end + "}}".len()..];
    }
    rendered.push_str(rest);
    Ok(rendered)
}

fn push_value(out: &mut String, value: &Value) {
    match value {
        Value::Null => {}
        Value::String(text) => out.push_str(text),
        other => {
            if let Ok(text) = serde_json::to_string(other) {
                out.push_str(&text);
            }
        }
    }
}

/// 解析单个模板路径（供执行器复用：Switch/FanOut/Pipeline 的 outputs 查找）。
pub(crate) fn resolve(
    path: &str,
    outputs: &serde_json::Map<String, Value>,
    extra: &BTreeMap<String, Value>,
) -> Result<Value, String> {
    let mut segments = path.split('.');
    let head = segments.next().ok_or_else(|| "empty template path".to_string())?;
    let mut current = extra
        .get(head)
        .or_else(|| outputs.get(head))
        .ok_or_else(|| format!("unknown template binding `{head}`"))?;
    for segment in segments {
        current = match current {
            Value::Object(map) => map
                .get(segment)
                .ok_or_else(|| format!("missing field `{segment}` in template path `{path}`"))?,
            Value::Array(items) => {
                let index: usize = segment
                    .parse()
                    .map_err(|_| format!("invalid array index `{segment}` in template path `{path}`"))?;
                items
                    .get(index)
                    .ok_or_else(|| format!("array index `{index}` out of range in template path `{path}`"))?
            }
            _ => {
                return Err(format!(
                    "cannot navigate `{segment}` into scalar in template path `{path}`"
                ))
            }
        };
    }
    Ok(current.clone())
}

#[cfg(test)]
#[path = "template_tests.rs"]
mod tests;
