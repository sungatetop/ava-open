//! widget 对齐：`widgets_values` 槽位 → 输入名映射、control_after_generate
//! 剥离、动态组合递归、fallback 启发式与默认值收集。

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

use super::json::{id_key, scalar_key, truthy, values_eq_loose};
use super::prompt::process_dynamic_prompt;
use super::schema::{
    dynamic_combo_option_keys, dynamic_combo_selected_subs, dynamic_prompt_input_names,
    extract_default, is_widget_input, schema_for, schema_section,
};

/// 动态组合嵌套深度上限：畸形 schema 降级为警告而非无限递归。
const MAX_DYNAMIC_COMBO_DEPTH: usize = 16;
/// control_after_generate 标记词（前端附加在 seed 类 widget 后的伪输入）。
const CONTROL_AFTER_GENERATE_VALUES: [&str; 4] = ["fixed", "increment", "decrement", "randomize"];

/// 列表形态 widget 值包裹 `{"__value__": ...}` 以区别于 `[node, slot]` 链接
/// （执行器在 execution.py 中剥包裹）。
pub(super) fn wrap_widget_value(value: &Value) -> Value {
    if value.is_array() {
        json!({"__value__": value})
    } else {
        value.clone()
    }
}

/// 收集节点的 widget 输入值。
pub(super) fn collect_widget_inputs(
    node: &Value,
    node_type: &str,
    object_info: &Value,
    link_inputs: &BTreeMap<String, Value>,
) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    let Some(widget_values) = node.get("widgets_values").filter(|v| !v.is_null()) else {
        return out;
    };
    let dynamic_prompt_names = dynamic_prompt_input_names(node_type, node, object_info);
    let emit = |out_value: &Value, name: &str| -> Value {
        let resolved = if dynamic_prompt_names.contains(name) {
            match out_value.as_str() {
                Some(s) => Value::String(process_dynamic_prompt(s)),
                None => out_value.clone(),
            }
        } else {
            out_value.clone()
        };
        wrap_widget_value(&resolved)
    };

    if let Some(dict_values) = widget_values.as_object() {
        // 已自描述形态：丢 UI-only 键、让链接覆盖。
        for (key, value) in dict_values {
            if key == "videopreview" || key == "preview" {
                continue;
            }
            if link_inputs.contains_key(key) {
                continue;
            }
            out.insert(key.clone(), emit(value, key));
        }
        return out;
    }
    let Some(list_values) = widget_values.as_array() else {
        return out;
    };

    if list_values.iter().any(Value::is_object) {
        absorb_dict_widget_values(list_values, &mut out, link_inputs);
        return out;
    }

    // 有 schema 时单次遍历同时完成名称配对、动态组合展开与控制标记剥离。
    let schema = schema_for(node_type, node, object_info);
    let pairs = schema
        .map(|s| schema_widget_pairs(s, list_values))
        .unwrap_or_default();
    if !pairs.is_empty() {
        for (name, value) in pairs {
            if name.is_empty() || link_inputs.contains_key(&name) {
                continue;
            }
            out.insert(name.clone(), emit(&value, &name));
        }
        return out;
    }

    // 无 schema（或 schema 无 widget 输入）：回退到位置式控制标记启发式 +
    // 节点输入名检查，对齐未知节点类型的参考行为。
    let filtered = filter_control_values(list_values, Some(node_type), Some(node), object_info);
    let names = fallback_widget_names(node, &filtered);
    if names.is_empty() {
        if !filtered.is_empty() {
            tracing::warn!(
                "无法为未知节点类型 {node_type:?}（节点 {}）映射 widget_values",
                id_key(node)
            );
        }
        return out;
    }
    for (i, value) in filtered.iter().enumerate() {
        if i >= names.len() {
            break;
        }
        let Some(name) = &names[i] else {
            continue;
        };
        if name.is_empty() || link_inputs.contains_key(name) {
            continue;
        }
        out.insert(name.clone(), emit(value, name));
    }
    out
}

/// 混合 dict 形态的 widgets_values（LoRA 加载器等）吸收。
fn absorb_dict_widget_values(
    widget_values: &[Value],
    out: &mut BTreeMap<String, Value>,
    link_inputs: &BTreeMap<String, Value>,
) {
    let mut lora_counter = 0usize;
    for value in widget_values {
        if let Some(dict) = value.as_object() {
            if dict.is_empty() {
                continue;
            }
            if let Some(name) = dict.get("type") {
                let name_str = scalar_key(name);
                if !name_str.is_empty()
                    && name_str != "None"
                    && !link_inputs.contains_key(&name_str)
                {
                    out.insert(name_str, value.clone());
                }
            } else if dict.contains_key("lora") {
                lora_counter += 1;
                let name = format!("lora_{lora_counter}");
                if link_inputs.contains_key(&name) {
                    continue;
                }
                let clean: Value = Value::Object(
                    dict.iter()
                        .filter(|(k, v)| k.as_str() != "strengthTwo" || !v.is_null())
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                );
                out.insert(name, clean);
            }
        } else if value.as_str() == Some("") {
            out.entry("➕ Add Lora".to_string())
                .or_insert_with(|| value.clone());
        }
    }
}

/// 一次有序遍历把 schema widget 输入与 `widgets_values` 槽位配对。
pub(super) fn schema_widget_pairs(schema: &Value, widget_values: &[Value]) -> Vec<(String, Value)> {
    let mut walker = PairsWalker {
        widget_values,
        vidx: 0,
        pairs: Vec::new(),
    };
    let mut ordered: Vec<(&str, &Value)> = Vec::new();
    for section in ["required", "optional"] {
        ordered.extend(schema_section(schema, section));
    }
    for (i, (input_name, input_spec)) in ordered.iter().enumerate() {
        let next = next_widget_spec(&ordered, i + 1);
        walker.consume(input_name, input_spec, 0, next);
    }
    walker.pairs
}

/// 下一个拥有 widget 槽位的输入 spec（连接输入不占槽位）。
fn next_widget_spec<'a, S: AsRef<str>>(
    entries: &[(S, &'a Value)],
    start: usize,
) -> Option<&'a Value> {
    if start >= entries.len() {
        return None;
    }
    entries[start..]
        .iter()
        .find(|(_, s)| is_widget_input(s).0)
        .map(|(_, s)| *s)
}

/// 配对遍历器：持有 `widgets_values` 消费游标（Python 经 nonlocal vidx）。
struct PairsWalker<'a> {
    widget_values: &'a [Value],
    vidx: usize,
    pairs: Vec<(String, Value)>,
}

impl PairsWalker<'_> {
    fn consume(&mut self, name: &str, spec: &Value, depth: usize, next_spec: Option<&Value>) {
        let (is_widget, is_dynamic) = is_widget_input(spec);
        if !is_widget || self.vidx >= self.widget_values.len() {
            return;
        }
        let value = self.widget_values[self.vidx].clone();
        self.pairs.push((name.to_string(), value.clone()));
        self.vidx += 1;
        if is_dynamic {
            let subs = dynamic_combo_selected_subs(name, spec, &value);
            let known = dynamic_combo_option_keys(spec);
            if subs.is_empty() && !known.iter().any(|k| values_eq_loose(k, &value)) {
                // 保存的 selector 在当前 schema 中已无对应选项（模型改名/下线
                // 或 object_info 与工作流版本错位）：子输入槽位不再消费，后续
                // widget 读位将错移；无法恢复对齐，但告警避免静默损坏。
                tracing::warn!(
                    "动态组合输入 {name:?} 的选择器 {value} 在当前 schema 中无匹配选项；后续 widget 值可能错位"
                );
            } else if depth >= MAX_DYNAMIC_COMBO_DEPTH {
                tracing::warn!(
                    "动态组合输入 {name:?} 嵌套超过 {MAX_DYNAMIC_COMBO_DEPTH} 层；停止子输入展开"
                );
            } else {
                for (j, (sub_name, sub_spec)) in subs.iter().enumerate() {
                    let next = next_widget_spec(&subs, j + 1);
                    self.consume(sub_name, sub_spec, depth + 1, next);
                }
            }
        } else if self.vidx < self.widget_values.len()
            && has_control_after_generate_companion(
                name,
                spec,
                &self.widget_values[self.vidx],
                next_spec,
            )
        {
            self.vidx += 1;
        }
    }
}

/// 剥离跟随 seed 类 widget 的 control_after_generate 标记串：schema 可用时仅接受紧跟在声明
/// `control_after_generate: True` 的输入之后的串；否则退化为位置启发式。
pub(super) fn filter_control_values(
    widget_values: &[Value],
    node_type: Option<&str>,
    node: Option<&Value>,
    object_info: &Value,
) -> Vec<Value> {
    let is_control = |v: &Value| {
        v.as_str()
            .is_some_and(|s| CONTROL_AFTER_GENERATE_VALUES.contains(&s))
    };
    let schema = match (node_type, node) {
        (Some(t), Some(n)) => schema_for(t, n, object_info),
        _ => None,
    };
    let Some(schema) = schema else {
        let mut out: Vec<Value> = Vec::new();
        let mut i = 0;
        while i < widget_values.len() {
            let value = &widget_values[i];
            if is_control(value) {
                i += 1;
                continue;
            }
            if i + 1 < widget_values.len() && is_control(&widget_values[i + 1]) {
                out.push(value.clone());
                i += 2;
                continue;
            }
            out.push(value.clone());
            i += 1;
        }
        return out;
    };

    let mut out: Vec<Value> = Vec::new();
    let mut vidx = 0usize;
    let mut widget_inputs: Vec<(&str, &Value)> = Vec::new();
    for section in ["required", "optional"] {
        for (name, spec) in schema_section(schema, section) {
            if is_widget_input(spec).0 {
                widget_inputs.push((name, spec));
            }
        }
    }
    for (i, (input_name, input_spec)) in widget_inputs.iter().enumerate() {
        if vidx >= widget_values.len() {
            break;
        }
        let (_, is_dynamic) = is_widget_input(input_spec);
        if is_dynamic {
            // 动态组合占 selector 槽 + 选中项的 widget 子输入槽，整段拷贝并
            // 与配对遍历器同步推进（只数 widget 子输入）。
            let sub_count =
                dynamic_combo_selected_subs(input_name, input_spec, &widget_values[vidx])
                    .into_iter()
                    .filter(|(_, spec)| is_widget_input(spec).0)
                    .count();
            let span = (1 + sub_count).min(widget_values.len() - vidx);
            out.extend(widget_values[vidx..vidx + span].iter().cloned());
            vidx += span;
            continue;
        }
        out.push(widget_values[vidx].clone());
        vidx += 1;
        let next_input_spec = widget_inputs.get(i + 1).map(|(_, spec)| *spec);
        if vidx < widget_values.len()
            && has_control_after_generate_companion(
                input_name,
                input_spec,
                &widget_values[vidx],
                next_input_spec,
            )
        {
            vidx += 1;
        }
    }
    while vidx < widget_values.len() {
        out.push(widget_values[vidx].clone());
        vidx += 1;
    }
    out
}

/// spec 是否为把 `value` 列为选项的 COMBO（列表型或 dict 型 options）。
fn combo_lists_option(input_spec: Option<&Value>, value: &Value) -> bool {
    let Some(spec) = input_spec else {
        return false;
    };
    let Some(arr) = spec.as_array() else {
        return false;
    };
    if arr.is_empty() {
        return false;
    }
    if let Some(list_type) = arr[0].as_array() {
        return list_type.iter().any(|o| values_eq_loose(o, value));
    }
    if let Some(opts) = arr
        .get(1)
        .filter(|o| o.is_object())
        .and_then(|o| o.get("options"))
        .and_then(Value::as_array)
    {
        return opts.iter().any(|o| values_eq_loose(o, value));
    }
    false
}

/// 判断 `next_value` 是否应作为 control_after_generate 标记消费
/// 显式 flag，或 seed 类
/// INT（名字含 `seed`，大小写不敏感）后的标记词；隐式路径拒绝把下一个
/// COMBO 自己声明的选项值当标记。
pub(super) fn has_control_after_generate_companion(
    input_name: &str,
    input_spec: &Value,
    next_value: &Value,
    next_input_spec: Option<&Value>,
) -> bool {
    let Some(next_str) = next_value.as_str() else {
        return false;
    };
    if !CONTROL_AFTER_GENERATE_VALUES.contains(&next_str) {
        return false;
    }
    let Some(arr) = input_spec.as_array() else {
        return false;
    };
    let options = arr.get(1).filter(|o| o.is_object());
    if options
        .and_then(|o| o.get("control_after_generate"))
        .is_some_and(truthy)
    {
        return true;
    }
    let input_type = arr.first();
    let is_seed_int = input_type.and_then(Value::as_str) == Some("INT")
        && input_name.to_lowercase().contains("seed");
    if !is_seed_int {
        return false;
    }
    !combo_lists_option(next_input_spec, next_value)
}

/// 无 schema 时的 fallback 输入名启发式。
fn fallback_widget_names(node: &Value, widget_values: &[Value]) -> Vec<Option<String>> {
    let ue_connectable = node
        .get("properties")
        .and_then(|p| p.get("ue_properties"))
        .and_then(|u| u.get("widget_ue_connectable"))
        .and_then(Value::as_object);
    if let Some(connectable) = ue_connectable.filter(|c| !c.is_empty()) {
        let names: Vec<Option<String>> = connectable.keys().map(|k| Some(k.clone())).collect();
        if names.len() >= widget_values.len() {
            return names.into_iter().take(widget_values.len()).collect();
        }
    }

    let mut all_inputs: Vec<String> = Vec::new();
    let mut connected: BTreeSet<String> = BTreeSet::new();
    let mut widget_flagged: Vec<String> = Vec::new();
    for inp in node
        .get("inputs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if !inp.is_object() {
            continue;
        }
        let Some(name) = inp.get("name").and_then(Value::as_str) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        all_inputs.push(name.to_string());
        if !inp.get("link").unwrap_or(&Value::Null).is_null() {
            connected.insert(name.to_string());
        }
        if truthy(&inp.get("widget").cloned().unwrap_or(Value::Null)) {
            widget_flagged.push(name.to_string());
        }
    }

    if !widget_flagged.is_empty() {
        if widget_values.len() > widget_flagged.len() {
            let take = widget_values.len() - widget_flagged.len();
            let mut names: Vec<Option<String>> = widget_flagged.iter().cloned().map(Some).collect();
            names.extend(
                all_inputs
                    .iter()
                    .filter(|n| !connected.contains(*n) && !widget_flagged.contains(n))
                    .take(take)
                    .cloned()
                    .map(Some),
            );
            return names;
        }
        return widget_flagged.into_iter().map(Some).collect();
    }

    let unconnected: Vec<String> = all_inputs
        .iter()
        .filter(|n| !connected.contains(*n))
        .cloned()
        .collect();
    if unconnected.len() >= widget_values.len() {
        return unconnected
            .into_iter()
            .take(widget_values.len())
            .map(Some)
            .collect();
    }
    Vec::new()
}

/// 收集 schema 默认值：跳过已有
/// widget/primitive/link 值的输入。
pub(super) fn collect_default_inputs(
    schema: Option<&Value>,
    widget_inputs: &BTreeMap<String, Value>,
    primitive_inputs: &BTreeMap<String, Value>,
    link_inputs: &BTreeMap<String, Value>,
) -> BTreeMap<String, Value> {
    let mut defaults = BTreeMap::new();
    let Some(schema) = schema else {
        return defaults;
    };
    for section in ["required", "optional"] {
        for (input_name, input_spec) in schema_section(schema, section) {
            if widget_inputs.contains_key(input_name)
                || primitive_inputs.contains_key(input_name)
                || link_inputs.contains_key(input_name)
            {
                continue;
            }
            if let Ok(default) = extract_default(input_spec) {
                defaults.insert(input_name.to_string(), wrap_widget_value(&default));
            }
        }
    }
    defaults
}
