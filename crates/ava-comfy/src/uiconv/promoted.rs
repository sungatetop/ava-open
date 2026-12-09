//! 提升输入（promoted inputs）：子图边界 widget 值由宿主实例持有
//! （ADR 0009），展开后需把宿主值覆盖到内部节点的默认值上。

use serde_json::Value;

use super::json::{as_int, py_str, scalar_key, values_eq_loose};
use super::schema::Defs;
use super::widgets::wrap_widget_value;
use super::{MODE_BYPASS, MODE_MUTED};

/// 嵌套提升链递归上限。
const MAX_NESTED_PROMOTION_DEPTH: usize = 32;
/// visit 递归上限（与 Python 参考实现的迭代上限同语义）。
const MAX_OVERLAY_DEPTH: usize = 10;

/// 一个子图声明的输入，按宿主视角。
#[derive(Clone)]
pub(super) struct PromotedInput {
    pub name: String,
    pub index: usize,
    /// 宿主 `widgets_values` 中的槽位；`None` 表示 socket-only 输入。
    pub value_index: Option<usize>,
    source_node: Option<String>,
    source_input: Option<String>,
    source_widget: Option<String>,
    nested: bool,
}

impl PromotedInput {
    /// widget 支撑的输入才在宿主上持有值。
    pub fn is_widget(&self) -> bool {
        self.value_index.is_some()
    }
}

/// 定义内节点 id 查找。
fn inner_node<'a>(sg: &'a Value, node_id: &Value) -> Option<&'a Value> {
    sg.get("nodes").and_then(Value::as_array)?.iter().find(|n| {
        n.is_object() && scalar_key(n.get("id").unwrap_or(&Value::Null)) == scalar_key(node_id)
    })
}

/// 定义内按名查输入 entry。
fn input_by_name<'a>(sg: &'a Value, name: &Value) -> Option<&'a Value> {
    sg.get("inputs")
        .and_then(Value::as_array)?
        .iter()
        .find(|i| i.is_object() && i.get("name").is_some_and(|n| values_eq_loose(n, name)))
}

/// 定义内按名查提升输入。
fn find_promoted(sg: &Value, defs: &Defs<'_>, name: &str) -> Option<PromotedInput> {
    promoted_inputs(sg, defs, 0)
        .into_iter()
        .find(|p| p.name == name)
}

/// 每个声明的子图输入与其宿主值槽位：按序走
/// input 的 `linkIds`，取首个落在 widget 支撑输入（或嵌套实例的提升
/// widget 输入）上的边界链接。
pub(super) fn promoted_inputs(sg: &Value, defs: &Defs<'_>, depth: usize) -> Vec<PromotedInput> {
    let links: Vec<&Value> = sg
        .get("links")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|l| l.is_object()).collect())
        .unwrap_or_default();
    let find_link = |link_id: &Value| -> Option<&Value> {
        // Python dict 宽松 ==：浮点整值命中 int 键。
        if !link_id.is_number() && !link_id.is_string() {
            return None;
        }
        links
            .iter()
            .copied()
            .find(|l| l.get("id").is_some_and(|id| values_eq_loose(id, link_id)))
    };
    let mut out: Vec<PromotedInput> = Vec::new();
    let mut value_index = 0usize;
    for (idx, inp) in sg
        .get("inputs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        if !inp.is_object() {
            continue;
        }
        let name = match inp.get("name") {
            Some(n) if !n.is_null() => scalar_key(n),
            _ => String::new(),
        };
        let mut source: Option<(String, String, Option<String>, bool)> = None;
        for link_id in inp
            .get("linkIds")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(link) = find_link(link_id) else {
                continue;
            };
            let Some(target) =
                inner_node(sg, &link.get("target_id").cloned().unwrap_or(Value::Null))
            else {
                continue;
            };
            let slot = link.get("target_slot").and_then(as_int);
            let entry = match slot {
                Some(s) if s >= 0 => target
                    .get("inputs")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.get(s as usize))
                    .filter(|e| e.is_object()),
                _ => None,
            };
            let Some(entry) = entry else {
                continue;
            };
            let inner_def = defs.get(&scalar_key(
                &target.get("type").cloned().unwrap_or(Value::Null),
            ));
            if let Some(inner_def) = inner_def {
                // 目标自身是子图实例：具体 widget 更深，经其自身提升解析。
                if depth < MAX_NESTED_PROMOTION_DEPTH {
                    let entry_name = scalar_key(&entry.get("name").cloned().unwrap_or(Value::Null));
                    let found = promoted_inputs(inner_def, defs, depth + 1)
                        .into_iter()
                        .any(|p| p.name == entry_name && p.is_widget());
                    if found {
                        source = Some((py_str(target.get("id")), entry_name, None, true));
                        break;
                    }
                }
                continue;
            }
            let marker = entry.get("widget").filter(|m| !m.is_null());
            if marker.is_some() {
                let widget_name = marker
                    .and_then(|m| m.get("name"))
                    .filter(|w| !w.is_null())
                    .map(scalar_key);
                let fallback = scalar_key(&entry.get("name").cloned().unwrap_or(Value::Null));
                let widget = widget_name.filter(|w| !w.is_empty()).unwrap_or(fallback);
                source = Some((
                    py_str(target.get("id")),
                    scalar_key(&entry.get("name").cloned().unwrap_or(Value::Null)),
                    Some(widget),
                    false,
                ));
                break;
            }
        }
        let Some((node_id, input_name, widget_name, nested)) = source else {
            out.push(PromotedInput {
                name,
                index: idx,
                value_index: None,
                source_node: None,
                source_input: None,
                source_widget: None,
                nested: false,
            });
            continue;
        };
        out.push(PromotedInput {
            name,
            index: idx,
            value_index: Some(value_index),
            source_node: Some(node_id),
            source_input: Some(input_name),
            source_widget: widget_name,
            nested,
        });
        value_index += 1;
    }
    out
}

/// 隔离条目。
fn quarantine_entries(instance: &Value) -> Vec<&Value> {
    instance
        .get("properties")
        .and_then(|p| p.get("proxyWidgetErrorQuarantine"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|e| e.is_object()).collect())
        .unwrap_or_default()
}

/// 宿主实例为 `pi` 物化的值；`None` 即 UNSET。
/// 顺序：隔离条目的 `hostValue` 优先，其次位置 `widgets_values` 槽位。
pub(super) fn host_value(instance: &Value, pi: &PromotedInput) -> Option<Value> {
    if !pi.is_widget() {
        return None;
    }
    for entry in quarantine_entries(instance).into_iter().rev() {
        let original = entry.get("originalEntry").and_then(Value::as_array);
        let matched = original.is_some_and(|orig| {
            orig.len() >= 2
                && scalar_key(&orig[0]) == "-1"
                && values_eq_loose(&orig[1], &Value::String(pi.name.clone()))
                && entry.get("hostValue").is_some()
        });
        if matched {
            return entry.get("hostValue").cloned();
        }
    }
    let values = instance.get("widgets_values").and_then(Value::as_array)?;
    let idx = pi.value_index?;
    values.get(idx).cloned()
}

/// 实例序列化 inputs[] 中名字为 `name` 的 entry。
fn instance_input<'a>(instance: &'a Value, name: &str) -> Option<&'a Value> {
    instance
        .get("inputs")
        .and_then(Value::as_array)?
        .iter()
        .find(|e| {
            e.is_object()
                && e.get("name")
                    .is_some_and(|n| values_eq_loose(n, &Value::String(name.to_string())))
        })
}

/// `link_id` 是否为 scope（工作流顶层 list 链接或定义内 dict 链接）中的
/// 活跃链接。
fn link_exists(scope: &Value, link_id: &Value) -> bool {
    let Some(links) = scope.get("links").and_then(Value::as_array) else {
        return false;
    };
    links.iter().any(|link| {
        if let Some(id) = link.get("id") {
            values_eq_loose(id, link_id)
        } else if let Some(arr) = link.as_array() {
            arr.first()
                .is_some_and(|first| values_eq_loose(first, link_id))
        } else {
            false
        }
    })
}

/// 从外部馈入实例输入 `name` 且在 scope 中活跃的链接 id；悬空 id 视为未链接。
fn live_external_link(scope: &Value, instance: &Value, name: &str) -> Option<Value> {
    let link_id = instance_input(instance, name)
        .and_then(|e| e.get("link"))
        .filter(|l| !l.is_null())?;
    if !link_exists(scope, link_id) {
        return None;
    }
    Some(link_id.clone())
}

/// 提升输入馈入的全部具体 `(内部节点路径, widget)`；边界越界时退化为 `deepest_source`。
pub(super) fn boundary_widget_targets(
    sg: &Value,
    pi: &PromotedInput,
    defs: &Defs<'_>,
) -> Vec<(Vec<String>, String)> {
    let inp = sg
        .get("inputs")
        .and_then(Value::as_array)
        .and_then(|arr| arr.get(pi.index))
        .filter(|i| i.is_object());
    let Some(inp) = inp else {
        return deepest_source(sg, pi, defs).into_iter().collect();
    };
    boundary_targets(sg, inp, defs, 0)
}

fn boundary_targets(
    sg: &Value,
    inp: &Value,
    defs: &Defs<'_>,
    depth: usize,
) -> Vec<(Vec<String>, String)> {
    if depth > MAX_NESTED_PROMOTION_DEPTH {
        return Vec::new();
    }
    let links: Vec<&Value> = sg
        .get("links")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|l| l.is_object()).collect())
        .unwrap_or_default();
    let mut out: Vec<(Vec<String>, String)> = Vec::new();
    for link_id in inp
        .get("linkIds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if !link_id.is_number() && !link_id.is_string() {
            continue;
        }
        let link = links
            .iter()
            .copied()
            .find(|l| l.get("id").is_some_and(|id| values_eq_loose(id, link_id)));
        let Some(link) = link else {
            continue;
        };
        let Some(target) = inner_node(sg, &link.get("target_id").cloned().unwrap_or(Value::Null))
        else {
            continue;
        };
        let slot = link.get("target_slot").and_then(as_int);
        let entry = match slot {
            Some(s) if s >= 0 => target
                .get("inputs")
                .and_then(Value::as_array)
                .and_then(|arr| arr.get(s as usize))
                .filter(|e| e.is_object()),
            _ => None,
        };
        let Some(entry) = entry else {
            continue;
        };
        let tid = py_str(target.get("id"));
        let inner_def = defs.get(&scalar_key(
            &target.get("type").cloned().unwrap_or(Value::Null),
        ));
        if let Some(inner_def) = inner_def {
            if let Some(inner_inp) = input_by_name(
                inner_def,
                &entry.get("name").cloned().unwrap_or(Value::Null),
            ) {
                for (path, w) in boundary_targets(inner_def, inner_inp, defs, depth + 1) {
                    let mut full = vec![tid.clone()];
                    full.extend(path);
                    out.push((full, w));
                }
            }
            continue;
        }
        if let Some(marker) = entry.get("widget").filter(|m| !m.is_null()) {
            let widget_name = marker.get("name").filter(|w| !w.is_null()).map(scalar_key);
            let fallback = scalar_key(&entry.get("name").cloned().unwrap_or(Value::Null));
            let widget = widget_name.filter(|w| !w.is_empty()).unwrap_or(fallback);
            out.push((vec![tid], widget));
        }
    }
    out
}

/// 穿过嵌套实例链解析 `pi` 背后的具体 widget 路径。
fn deepest_source(
    sg: &Value,
    pi: &PromotedInput,
    defs: &Defs<'_>,
) -> Option<(Vec<String>, String)> {
    let mut path: Vec<String> = Vec::new();
    let mut current_sg = sg;
    let mut current: PromotedInput = pi.clone();
    for _ in 0..MAX_NESTED_PROMOTION_DEPTH {
        let node = current.source_node.clone()?;
        path.push(node.clone());
        if !current.nested {
            let widget = current.source_widget.take()?;
            return Some((path, widget));
        }
        let inner = current_sg
            .get("nodes")
            .and_then(Value::as_array)?
            .iter()
            .find(|n| scalar_key(n.get("id").unwrap_or(&Value::Null)) == node);
        let source_input = current.source_input.clone()?;
        let inner_def = inner
            .and_then(|n| defs.get(&scalar_key(&n.get("type").cloned().unwrap_or(Value::Null))))?;
        let nxt = find_promoted(inner_def, defs, &source_input)?;
        current_sg = inner_def;
        current = nxt;
    }
    None
}

/// 把宿主持有的提升 widget 值覆盖到展开后内部节点上。先访问内部实例（外层宿主赢）。
pub(super) fn overlay_promoted_host_values(
    api_prompt: &mut serde_json::Map<String, Value>,
    workflow: &Value,
    defs: &Defs<'_>,
) {
    fn visit(
        api_prompt: &mut serde_json::Map<String, Value>,
        instance: &Value,
        sg: &Value,
        scope: &Value,
        defs: &Defs<'_>,
        prefix: &str,
        depth: usize,
    ) {
        let mode = instance.get("mode");
        let muted =
            super::json::mode_is(mode, MODE_MUTED) || super::json::mode_is(mode, MODE_BYPASS);
        if depth > MAX_OVERLAY_DEPTH || muted {
            return;
        }
        for inner in sg
            .get("nodes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if !inner.is_object() {
                continue;
            }
            if let Some(inner_def) = defs.get(&scalar_key(
                &inner.get("type").cloned().unwrap_or(Value::Null),
            )) {
                let inner_prefix = format!("{prefix}:{}", py_str(inner.get("id")));
                visit(
                    api_prompt,
                    inner,
                    inner_def,
                    sg,
                    defs,
                    &inner_prefix,
                    depth + 1,
                );
            }
        }
        for pi in promoted_inputs(sg, defs, 0) {
            if !pi.is_widget() || live_external_link(scope, instance, &pi.name).is_some() {
                continue;
            }
            let Some(value) = host_value(instance, &pi) else {
                continue;
            };
            // 该输入馈入的每个内部 widget（修复的 primitive 扇出有多个目标）。
            for (path, widget) in boundary_widget_targets(sg, &pi, defs) {
                let key = [prefix]
                    .into_iter()
                    .chain(path.iter().map(String::as_str))
                    .collect::<Vec<_>>()
                    .join(":");
                let Some(entry) = api_prompt.get_mut(&key).and_then(Value::as_object_mut) else {
                    continue;
                };
                // api_prompt 由本转换器构建，inputs 恒为对象；畸形兜底跳过。
                let Some(inputs_obj) = entry.get_mut("inputs").and_then(Value::as_object_mut)
                else {
                    continue;
                };
                if let Some(current) = inputs_obj.get(&widget) {
                    // 已从定义内部接线：链接优先，宿主值不覆盖。
                    if current.is_array() && current.as_array().is_some_and(|a| a.len() == 2) {
                        continue;
                    }
                }
                inputs_obj.insert(widget, wrap_widget_value(&value));
            }
        }
    }

    for node in workflow
        .get("nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if !node.is_object() {
            continue;
        }
        if let Some(sg) = defs.get(&scalar_key(
            &node.get("type").cloned().unwrap_or(Value::Null),
        )) {
            let prefix = py_str(node.get("id"));
            visit(api_prompt, node, sg, workflow, defs, &prefix, 0);
        }
    }
}
