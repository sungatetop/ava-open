//! 链接映射与穿透追踪：Reroute 链、Get/Set 变量、bypass 直通、
//! PrimitiveNode 值传播预扫描。

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::expand::SubgraphCtx;
use super::json::{as_int, id_key, int_key_loose, mode_is, py_int_cast, py_str, values_eq_loose};
use super::MODE_BYPASS;

/// 链接表中追踪所需的端点（target/type 在后续流程无消费者，故省略）。
#[derive(Debug, Clone)]
pub(super) struct LinkEntry {
    pub source_id: Value,
    pub source_slot: Value,
}

/// 上游解析辅助束。
pub(super) struct Tracers<'a> {
    pub link_map: BTreeMap<i64, LinkEntry>,
    pub node_by_id: BTreeMap<String, &'a Value>,
    pub bypassed: BTreeSet<String>,
    pub reroute_sources: BTreeMap<String, (Value, Value)>,
    pub set_sources: BTreeMap<String, (Value, Value)>,
    pub get_vars: BTreeMap<String, String>,
    pub subgraph_ctx: SubgraphCtx,
}

impl Tracers<'_> {
    /// 沿 Reroute 链迭代回溯（seen 集合防环）。
    pub fn trace_reroute(&self, src_id: Value, src_slot: Value) -> (Value, Value) {
        let mut src_id = src_id;
        let mut src_slot = src_slot;
        let mut seen: BTreeSet<String> = BTreeSet::new();
        loop {
            let key = py_str(Some(&src_id));
            if seen.contains(&key) {
                return (src_id, src_slot);
            }
            let Some((next_id, next_slot)) = self.reroute_sources.get(&key) else {
                return (src_id, src_slot);
            };
            seen.insert(key);
            let (next_id, next_slot) = (next_id.clone(), next_slot.clone());
            src_id = next_id;
            src_slot = next_slot;
        }
    }

    /// 沿 GetNode → SetNode 变量对迭代回溯（seen 防重复变量名成环）。
    pub fn trace_get_set(&self, src_id: Value, src_slot: Value) -> (Value, Value) {
        let mut src_id = src_id;
        let mut src_slot = src_slot;
        let mut seen: BTreeSet<String> = BTreeSet::new();
        loop {
            let key = py_str(Some(&src_id));
            if seen.contains(&key) {
                return (src_id, src_slot);
            }
            let Some(var_name) = self.get_vars.get(&key) else {
                return (src_id, src_slot);
            };
            seen.insert(key);
            let Some((next_id, next_slot)) = self.set_sources.get(var_name) else {
                return (src_id, src_slot);
            };
            let (next_id, next_slot) = (next_id.clone(), next_slot.clone());
            src_id = next_id;
            src_slot = next_slot;
        }
    }

    /// 穿透 bypass 节点直通到上游非 bypass 源（迭代）。
    pub fn trace_bypassed(&self, src_id: Value, src_slot: Value) -> (Value, Value) {
        let mut src_id = src_id;
        let mut src_slot = src_slot;
        let mut seen: BTreeSet<String> = BTreeSet::new();
        loop {
            let seen_key = py_str(Some(&src_id));
            if seen.contains(&seen_key) {
                return (src_id, src_slot);
            }
            seen.insert(seen_key);
            if !self.bypassed.contains(&py_str(Some(&src_id))) {
                return (src_id, src_slot);
            }
            let Some(node) = self.node_by_id.get(&py_str(Some(&src_id))) else {
                return (src_id, src_slot);
            };

            let outputs = node.get("outputs").and_then(Value::as_array);
            let inputs = node.get("inputs").and_then(Value::as_array);
            // 守卫槽位索引：畸形工作流可能有非数字 slot；Python int() 语义
            // 宽容（浮点截断/数字字符串），None → 0，失败 → 0。
            let slot_idx = if src_slot.is_null() {
                0
            } else {
                py_int_cast(&src_slot).unwrap_or(0)
            };
            let output_type = outputs
                .filter(|outs| slot_idx >= 0 && (slot_idx as usize) < outs.len())
                .and_then(|outs| outs.get(slot_idx as usize))
                .filter(|o| o.is_object())
                .and_then(|o| o.get("type"));

            // 输入选择优先级（前端严格匹配 + 参考转换器的宽松回退）：
            // 1. 同槽输入且类型可连接输出类型
            // 2. 首个类型与输出类型精确相等的输入
            // 3. 首个类型连接兼容的输入（处理 `*` 与逗号分隔备选）
            // 4. 首个有链接的输入（保用户意图；类型不合由执行器报错）
            let same_slot = inputs.and_then(|ins| {
                ins.get(slot_idx.max(0) as usize).filter(|inp| {
                    slot_idx >= 0 && (slot_idx as usize) < ins.len() && inp.is_object()
                })
            });
            let mut chosen: Option<&Value> = None;
            if let Some(inp) = same_slot {
                let lid = inp.get("link").filter(|l| !l.is_null());
                if let Some(lid) = lid {
                    if self.link_contains(lid) && is_valid_connection(inp.get("type"), output_type)
                    {
                        chosen = Some(lid);
                    }
                }
            }
            if chosen.is_none() {
                let mut exact: Option<&Value> = None;
                let mut compat: Option<&Value> = None;
                let mut fallback: Option<&Value> = None;
                for inp in inputs.into_iter().flatten() {
                    if !inp.is_object() {
                        continue;
                    }
                    let Some(lid) = inp.get("link").filter(|l| !l.is_null()) else {
                        continue;
                    };
                    if !self.link_contains(lid) {
                        continue;
                    }
                    let inp_type = inp.get("type");
                    if fallback.is_none() {
                        fallback = Some(lid);
                    }
                    let type_matches = output_type.is_some_and(|o| !o.is_null())
                        && values_eq_loose(
                            inp_type.unwrap_or(&Value::Null),
                            output_type.unwrap_or(&Value::Null),
                        );
                    if type_matches && exact.is_none() {
                        exact = Some(lid);
                    }
                    if compat.is_none() && is_valid_connection(inp_type, output_type) {
                        compat = Some(lid);
                    }
                }
                chosen = exact.or(compat).or(fallback);
            }
            let Some(chosen_link) = chosen else {
                return (src_id, src_slot);
            };
            let Some(entry) = self.link_get(chosen_link) else {
                return (src_id, src_slot);
            };
            let (up_id, up_slot) = (entry.source_id.clone(), entry.source_slot.clone());
            let (up_id, up_slot) = self.trace_get_set(up_id, up_slot);
            let (up_id, up_slot) = self.trace_reroute(up_id, up_slot);
            src_id = up_id;
            src_slot = up_slot;
        }
    }

    /// Python dict 成员查找的宽松形态：浮点整值命中 int 键。
    fn link_contains(&self, lid: &Value) -> bool {
        int_key_loose(lid).is_some_and(|k| self.link_map.contains_key(&k))
    }

    fn link_get(&self, lid: &Value) -> Option<&LinkEntry> {
        int_key_loose(lid).and_then(|k| self.link_map.get(&k))
    }
}

/// 构建链接表：`[id, src, slot, tgt, slot, type]`。
pub(super) fn build_link_map(links: &[Value]) -> BTreeMap<i64, LinkEntry> {
    let mut map = BTreeMap::new();
    for link in links {
        let Some(arr) = link.as_array() else {
            continue;
        };
        if arr.len() < 6 {
            continue;
        }
        let Some(link_id) = as_int(&arr[0]) else {
            continue;
        };
        map.insert(
            link_id,
            LinkEntry {
                source_id: arr[1].clone(),
                source_slot: arr[2].clone(),
            },
        );
    }
    map
}

/// PrimitiveNode 首个 widget 值传播表。
pub(super) fn collect_primitive_values(nodes: &[Value]) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for node in nodes {
        if node.get("type").and_then(Value::as_str) != Some("PrimitiveNode") {
            continue;
        }
        let Some(widgets) = node.get("widgets_values").and_then(Value::as_array) else {
            continue;
        };
        if let Some(first) = widgets.first() {
            out.insert(id_key(node), first.clone());
        }
    }
    out
}

/// bypass 节点 id 集合（mode == 4）。
pub(super) fn collect_bypassed(nodes: &[Value]) -> BTreeSet<String> {
    nodes
        .iter()
        .filter(|n| mode_is(n.get("mode"), MODE_BYPASS))
        .map(id_key)
        .collect()
}

/// Reroute 链首跳源表。
pub(super) fn collect_reroute_sources(
    nodes: &[Value],
    link_map: &BTreeMap<i64, LinkEntry>,
) -> BTreeMap<String, (Value, Value)> {
    let mut out = BTreeMap::new();
    for node in nodes {
        if node.get("type").and_then(Value::as_str) != Some("Reroute") {
            continue;
        }
        let first = node
            .get("inputs")
            .and_then(Value::as_array)
            .and_then(|inputs| inputs.first())
            .filter(|inp| inp.is_object());
        let Some(link_id) = first.and_then(|inp| inp.get("link")).and_then(as_int) else {
            continue;
        };
        if let Some(ld) = link_map.get(&link_id) {
            out.insert(id_key(node), (ld.source_id.clone(), ld.source_slot.clone()));
        }
    }
    out
}

/// SetNode 发布变量 → 源；GetNode 读取变量。
pub(super) fn collect_get_set_mappings(
    nodes: &[Value],
    link_map: &BTreeMap<i64, LinkEntry>,
) -> (BTreeMap<String, (Value, Value)>, BTreeMap<String, String>) {
    let mut set_sources = BTreeMap::new();
    let mut get_vars = BTreeMap::new();
    for node in nodes {
        let Some(widgets) = node.get("widgets_values").and_then(Value::as_array) else {
            continue;
        };
        let Some(var_name) = widgets.first().and_then(Value::as_str) else {
            continue;
        };
        if var_name.is_empty() {
            continue;
        }
        match node.get("type").and_then(Value::as_str) {
            Some("SetNode") => {
                for inp in node
                    .get("inputs")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if !inp.is_object() {
                        continue;
                    }
                    let Some(lid) = inp.get("link").and_then(as_int) else {
                        continue;
                    };
                    if let Some(ld) = link_map.get(&lid) {
                        set_sources.insert(
                            var_name.to_string(),
                            (ld.source_id.clone(), ld.source_slot.clone()),
                        );
                        break;
                    }
                }
            }
            Some("GetNode") => {
                get_vars.insert(id_key(node), var_name.to_string());
            }
            _ => {}
        }
    }
    (set_sources, get_vars)
}

/// LoadImageOutput 是 UI 独有的输出浏览文件选择器，无 Python 类，输出排除
/// （其余 UI-only 类型按名过滤）。
pub(super) fn collect_excluded(nodes: &[Value]) -> BTreeSet<String> {
    nodes
        .iter()
        .filter(|n| n.get("type").and_then(Value::as_str) == Some("LoadImageOutput"))
        .map(id_key)
        .collect()
}

/// LiteGraph `isValidConnection` 镜像：`*`/`""`/0 通配；逗号分隔备选展开；
/// 其余按小写比较类型名。
pub(super) fn is_valid_connection(type_a: Option<&Value>, type_b: Option<&Value>) -> bool {
    let null = Value::Null;
    is_valid_connection_value(type_a.unwrap_or(&null), type_b.unwrap_or(&null))
}

fn is_valid_connection_value(a: &Value, b: &Value) -> bool {
    // `in (0, "", "*")` 归一为 0（字符串 "0" 不命中，仅数值 0 / "" / "*"）。
    let norm = |t: &Value| -> Value {
        let is_zero = matches!(t, Value::Number(n) if n.as_f64() == Some(0.0));
        let is_empty_or_star = t.as_str().is_some_and(|s| s.is_empty() || s == "*");
        if is_zero || is_empty_or_star {
            Value::from(0)
        } else {
            t.clone()
        }
    };
    let a = norm(a);
    let b = norm(b);
    // `not type_a or not type_b or type_a == type_b`：None/0/"" 直连，相等直连。
    if !super::json::truthy(&a) || !super::json::truthy(&b) || values_eq_loose(&a, &b) {
        return true;
    }
    let a_s = super::json::scalar_key(&a).to_lowercase();
    let b_s = super::json::scalar_key(&b).to_lowercase();
    if !a_s.contains(',') && !b_s.contains(',') {
        return a_s == b_s;
    }
    a_s.split(',').any(|x| {
        b_s.split(',').any(|y| {
            let xa = Value::String(x.trim().to_string());
            let ya = Value::String(y.trim().to_string());
            is_valid_connection_value(&xa, &ya)
        })
    })
}
