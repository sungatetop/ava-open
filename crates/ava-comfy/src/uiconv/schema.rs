//! UI 结构与 schema 解析：格式判定、子图定义收集、object_info 检索、
//! INPUT_TYPES 规则（widget 判定、动态组合、默认值、COMBO 归一化）。
//!
//! **声明序说明**：Python dict 保持 JSON 文件序，serde_json 默认为
//! `BTreeMap`（字母序）。widget 与 `widgets_values` 的位置配对依赖 input
//! 的声明序，故凡按声明序遍历 schema input 的位置均经 `input_order`
//! 数组重建（fixture 的 70 个类均已验证完整覆盖）；`input_order` 未覆
//! 盖的键退化为字母序追加（动态组合选项子输入无此数组，实测 fixture
//! 中命中的组合至多 1 个 widget 子输入，不受影响）。

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::json::{truthy, values_eq_loose};

/// 前端 DOM widget 类型：序列化槽位的 Uppercase DOM widgets。
const FRONTEND_DOM_WIDGET_TYPES: [&str; 6] = [
    "LOAD_3D",
    "LOAD_3D_ADVANCED",
    "PREVIEW_3D",
    "AUDIO_UI",
    "IMAGEUPLOAD",
    "AUDIOUPLOAD",
];

/// 子图定义表：subgraph uuid → 定义节点（借用，不复制）。
pub(super) type Defs<'a> = BTreeMap<String, &'a Value>;

/// 输入 schema 无默认值时的哨兵。
#[derive(Debug)]
pub(super) struct Missing;

/// 若输入已是 API 格式则返回 true。
pub(super) fn is_api_format(workflow: &Value) -> bool {
    let Some(obj) = workflow.as_object() else {
        return false;
    };
    if obj.contains_key("nodes") && obj.contains_key("links") {
        return false;
    }
    obj.iter().any(|(key, value)| {
        !matches!(key.as_str(), "prompt" | "extra_data" | "client_id")
            && value.get("class_type").is_some()
    })
}

/// 子图实例节点的 `type` 是其定义的 uuid（36 字符 8-4-4-4-12）。
pub(super) fn is_subgraph_uuid(node_type: &Value) -> bool {
    let Some(s) = node_type.as_str() else {
        return false;
    };
    if s.len() != 36 {
        return false;
    }
    let parts: Vec<&str> = s.split('-').collect();
    parts.len() == 5 && parts.iter().map(|p| p.len()).eq([8, 4, 4, 4, 12])
}

/// 收集 `definitions.subgraphs` 中可用的子图定义（键为非空字符串 id）。
pub(super) fn collect_subgraph_defs(workflow: &Value) -> Defs<'_> {
    let mut defs = BTreeMap::new();
    let Some(subgraphs) = workflow
        .get("definitions")
        .and_then(|d| d.get("subgraphs"))
        .and_then(Value::as_array)
    else {
        return defs;
    };
    for sg in subgraphs {
        let Some(sg_id) = sg.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !sg_id.is_empty() {
            defs.insert(sg_id.to_string(), sg);
        }
    }
    defs
}

/// 解析节点类型对应的 schema：`properties["Node name for S&R"]` 优先
/// （litegraph 子图实例在 properties 中存真实类名），否则按节点 type 查。
pub(super) fn schema_for<'a>(
    node_type: &str,
    node: &Value,
    object_info: &'a Value,
) -> Option<&'a Value> {
    let alt_name = node
        .get("properties")
        .and_then(|p| p.get("Node name for S&R"))
        .and_then(Value::as_str);
    if let Some(schema) = alt_name.and_then(|name| object_info.get(name)) {
        return Some(schema);
    }
    object_info.get(node_type)
}

/// schema 的 `input.<section>` 条目，按 `input_order` 重建声明序；
/// 未覆盖键按字母序追加。空 schema / 畸形形态返回空。
pub(super) fn schema_section<'a>(schema: &'a Value, section: &str) -> Vec<(&'a str, &'a Value)> {
    let Some(section_def) = schema
        .get("input")
        .and_then(|input| input.get(section))
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    let mut out: Vec<(&str, &Value)> = Vec::with_capacity(section_def.len());
    let mut covered = BTreeSet::new();
    if let Some(order) = schema
        .get("input_order")
        .and_then(|o| o.get(section))
        .and_then(Value::as_array)
    {
        for name in order.iter().filter_map(Value::as_str) {
            if let Some(spec) = section_def.get(name) {
                covered.insert(name);
                out.push((name, spec));
            }
        }
    }
    for (name, spec) in section_def {
        if !covered.contains(name.as_str()) {
            out.push((name.as_str(), spec));
        }
    }
    out
}

/// 声明序输入名列表（input_order 优先，
/// 退化到 input dict 键序即字母序）。
pub(super) fn ordered_input_names(
    node_type: &str,
    node: &Value,
    object_info: &Value,
) -> Vec<String> {
    let Some(schema) = schema_for(node_type, node, object_info) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for section in ["required", "optional"] {
        if let Some(order) = schema
            .get("input_order")
            .and_then(|o| o.get(section))
            .and_then(Value::as_array)
        {
            // Python 直接 extend 任意元素；非字符串元素在后续 dict 键
            // 比较中恒为 no-op，此处等价地跳过。
            out.extend(order.iter().filter_map(Value::as_str).map(str::to_string));
        }
    }
    if !out.is_empty() {
        return out;
    }
    for section in ["required", "optional"] {
        for (name, _) in schema_section(schema, section) {
            out.push(name.to_string());
        }
    }
    out
}

/// INPUT_TYPES spec 的 widget 判定，返回 `(is_widget, is_dynamic_combo)`。
pub(super) fn is_widget_input(input_spec: &Value) -> (bool, bool) {
    let Some(spec) = input_spec.as_array() else {
        return (false, false);
    };
    if spec.is_empty() {
        return (false, false);
    }
    let options = spec.get(1).filter(|o| o.is_object());
    let option_flag = |key: &str| options.and_then(|o| o.get(key)).is_some_and(truthy);
    // forceInput / defaultInput 显式降级为纯连接槽，不占 widgets_values 槽位。
    if option_flag("forceInput") || option_flag("defaultInput") {
        return (false, false);
    }
    let input_type = &spec[0];
    // widgetType 覆盖 socket 类型参与 widget 判定（非空字符串即拥有槽位）。
    let widget_type = options
        .and_then(|o| o.get("widgetType"))
        .and_then(Value::as_str);
    if widget_type.is_some_and(|w| !w.is_empty()) {
        return (true, false);
    }
    if input_type.is_array() {
        return (true, false); // 选项列表型 COMBO
    }
    if let Some(t) = input_type.as_str() {
        if t.is_empty() || t == "*" {
            return (false, false); // 通配连接类型，前端不渲染 widget
        }
        if matches!(t, "INT" | "FLOAT" | "STRING" | "BOOLEAN" | "COMBO") {
            return (true, false);
        }
        if FRONTEND_DOM_WIDGET_TYPES.contains(&t) {
            return (true, false);
        }
        if t.starts_with("COMFY_") && t.contains("COMBO") {
            return (true, true);
        }
        if !python_is_upper(t) {
            return (true, false); // 小写自定义 widget 类型
        }
    }
    (false, false)
}

/// Python `str.isupper()`：存在 cased 字符且无小写字符。
pub(super) fn python_is_upper(s: &str) -> bool {
    let has_cased = s.chars().any(|c| c.is_uppercase() || c.is_lowercase());
    has_cased && !s.chars().any(char::is_lowercase)
}

/// 动态组合选中选项的子输入 spec 列表 `(dotted_name, spec)`；widget 判定
/// 交给调用方的 [`is_widget_input`]。未知选中项或畸形选项块返回空。
pub(super) fn dynamic_combo_selected_subs<'a>(
    input_name: &str,
    input_spec: &'a Value,
    selected: &Value,
) -> Vec<(String, &'a Value)> {
    let Some(spec) = input_spec.as_array() else {
        return Vec::new();
    };
    if spec.len() < 2 {
        return Vec::new();
    }
    let Some(options) = spec
        .get(1)
        .and_then(|meta| meta.get("options"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    for option in options {
        let Some(key) = option.get("key") else {
            continue;
        };
        if !values_eq_loose(key, selected) {
            continue;
        }
        let Some(sub_def) = option.get("inputs").and_then(Value::as_object) else {
            return Vec::new();
        };
        let mut subs: Vec<(String, &Value)> = Vec::new();
        for section in ["required", "optional"] {
            let Some(section_def) = sub_def.get(section).and_then(Value::as_object) else {
                continue;
            };
            // BTreeMap 字母序（声明序不可恢复，见模块文档说明）。
            for (sub_name, sub_spec) in section_def {
                subs.push((format!("{input_name}.{sub_name}"), sub_spec));
            }
        }
        return subs;
    }
    Vec::new()
}

/// 动态组合声明的全部选项 key（保持 options 数组顺序）。
pub(super) fn dynamic_combo_option_keys(input_spec: &Value) -> Vec<&Value> {
    let Some(spec) = input_spec.as_array() else {
        return Vec::new();
    };
    if spec.len() < 2 {
        return Vec::new();
    }
    spec.get(1)
        .and_then(|meta| meta.get("options"))
        .and_then(Value::as_array)
        .map(|options| options.iter().filter_map(|o| o.get("key")).collect())
        .unwrap_or_default()
}

/// schema 声明 `dynamicPrompts: true` 的输入名集合。
pub(super) fn dynamic_prompt_input_names(
    node_type: &str,
    node: &Value,
    object_info: &Value,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(schema) = schema_for(node_type, node, object_info) else {
        return out;
    };
    for section in ["required", "optional"] {
        for (name, spec) in schema_section(schema, section) {
            let Some(arr) = spec.as_array() else {
                continue;
            };
            if arr.len() < 2 {
                continue;
            }
            let flag = arr
                .get(1)
                .filter(|o| o.is_object())
                .and_then(|o| o.get("dynamicPrompts"))
                .is_some_and(truthy);
            if flag {
                out.insert(name.to_string());
            }
        }
    }
    out
}

/// 从 spec 提取默认值：`options.default` 键存在
/// 即用（含 null）→ 选项列表首项 → COMBO options 首项；否则 [`Missing`]。
pub(super) fn extract_default(input_spec: &Value) -> Result<Value, Missing> {
    let Some(spec) = input_spec.as_array() else {
        return Err(Missing);
    };
    if spec.is_empty() {
        return Err(Missing);
    }
    let options = spec.get(1).filter(|o| o.is_object());
    if let Some(default) = options.and_then(|o| o.get("default")) {
        return Ok(default.clone());
    }
    let input_type = &spec[0];
    if let Some(choices) = input_type.as_array() {
        if let Some(first) = choices.first() {
            return Ok(first.clone());
        }
    }
    if input_type.as_str() == Some("COMBO") {
        if let Some(first) = options
            .and_then(|o| o.get("options"))
            .and_then(Value::as_array)
            .and_then(|a| a.first())
        {
            return Ok(first.clone());
        }
    }
    Err(Missing)
}

/// COMBO 值归一化：值不在选项列表时按大小写不敏感匹配替换为规范选项；
/// 归一 COMBO 值列表（数值整值/浮点统一、去重）。
pub(super) fn normalize_combo_values(
    schema: Option<&Value>,
    inputs: &mut serde_json::Map<String, Value>,
) {
    let Some(schema) = schema else {
        return;
    };
    for section in ["required", "optional"] {
        for (name, spec) in schema_section(schema, section) {
            let Some(value) = inputs.get(name) else {
                continue;
            };
            let Some(value_str) = value.as_str() else {
                continue;
            };
            let Some(allowed) = spec.as_array().map(|a| a.first()).unwrap_or(None) else {
                continue;
            };
            let Some(allowed_list) = allowed.as_array() else {
                continue;
            };
            if allowed_list.iter().any(|o| values_eq_loose(o, value)) {
                continue;
            }
            let lower_value = value_str.to_lowercase();
            for option in allowed_list {
                if let Some(option_str) = option.as_str() {
                    if option_str.to_lowercase() == lower_value {
                        inputs.insert(name.to_string(), option.clone());
                        break;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "schema_tests.rs"]
mod tests;
