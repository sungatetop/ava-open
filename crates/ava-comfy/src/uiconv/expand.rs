//! 子图展开：把子图实例节点递归内联为内部节点 + 内部链接，并记录
//! 边界映射供后续链接端点重写。

use std::collections::BTreeMap;

use serde_json::Value;

use super::json::{as_int, id_key, int_key_loose, py_str, values_eq_loose};
use super::schema::{is_subgraph_uuid, Defs};
use super::{MODE_BYPASS, MODE_MUTED, SUBGRAPH_INPUT_NODE_ID, SUBGRAPH_OUTPUT_NODE_ID};

/// 展开后的内部端点：(内部节点 id, 内部槽位)。
pub(super) type InnerEndpoint = (Value, Value);
/// 实例节点 id 串 → {子图输入槽: 内部端点列表}。
pub(super) type InputTargets = BTreeMap<String, BTreeMap<i64, Vec<InnerEndpoint>>>;
/// 实例节点 id 串 → [((内部节点 id, 内部槽), 输出槽)]，保持插入序、
/// 同键覆盖原位（Python dict 语义）。
pub(super) type OutputSources = Vec<(InnerEndpoint, i64)>;

/// 展开期记账：用于把跨界链接解析到内部端点。
#[derive(Default)]
pub(super) struct SubgraphCtx {
    pub(super) input_targets: InputTargets,
    pub(super) output_sources: BTreeMap<String, OutputSources>,
    /// 实例节点 id 串 → {外层输入槽: 子图输入槽}（名称错位时映射）。
    pub(super) outer_to_input_idx: BTreeMap<String, BTreeMap<i64, i64>>,
}

/// 解析上限：防畸形输入的循环引用。
const MAX_RESOLUTION_DEPTH: usize = 100;
/// 子图展开轮数上限：每轮内联全部可展开实例，10 轮足以覆盖任意实际嵌套。
const MAX_SUBGRAPH_ITERATIONS: usize = 10;

/// 递归展开全部子图实例，返回（展开后节点、累积链接、边界映射）。
pub(super) fn expand_subgraphs(
    mut nodes: Vec<Value>,
    mut links: Vec<Value>,
    defs: &Defs<'_>,
) -> (Vec<Value>, Vec<Value>, SubgraphCtx) {
    let mut ctx = SubgraphCtx::default();
    if defs.is_empty() {
        return (nodes, links, ctx);
    }
    for _iteration in 0..MAX_SUBGRAPH_ITERATIONS {
        let mut expanded: Vec<Value> = Vec::with_capacity(nodes.len());
        let mut found_any = false;
        for node in nodes {
            // node_type 同时满足 uuid 形态与定义表命中才可展开。
            let node_type = node.get("type");
            let sg = node_type
                .and_then(Value::as_str)
                .and_then(|t| defs.get(t))
                .filter(|_| is_subgraph_uuid(node_type.unwrap_or(&Value::Null)));
            // 前端语义：实例自身 muted/bypassed 时不内联，
            // 实例留在节点列表里由常规 mode 检查排除；bypass 的直通经
            // trace_bypassed 沿实例外层输入处理。
            let mode = node.get("mode");
            let muted_or_bypassed =
                super::json::mode_is(mode, MODE_MUTED) || super::json::mode_is(mode, MODE_BYPASS);
            match (sg, muted_or_bypassed) {
                (Some(sg), false) => {
                    found_any = true;
                    let (sg_nodes, sg_links, input_map, output_map) =
                        expand_one_subgraph(&node, sg, &links);
                    expanded.extend(sg_nodes);
                    links.extend(sg_links);
                    let id = id_key(&node);
                    ctx.input_targets.insert(id.clone(), input_map);
                    ctx.output_sources.insert(id.clone(), output_map);
                    ctx.outer_to_input_idx
                        .insert(id, outer_slot_to_input_idx(&node, sg));
                }
                _ => expanded.push(node),
            }
        }
        nodes = expanded;
        if !found_any {
            return (nodes, links, ctx);
        }
    }
    tracing::warn!("子图展开触及迭代上限 —— 可能存在循环引用");
    (nodes, links, ctx)
}

/// 外层节点输入槽 → 子图定义输入槽（按名称对齐）。
fn outer_slot_to_input_idx(outer_node: &Value, sg_def: &Value) -> BTreeMap<i64, i64> {
    let sg_inputs: Vec<&Value> = sg_def
        .get("inputs")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|v| v.is_object()).collect())
        .unwrap_or_default();
    let mut mapping = BTreeMap::new();
    for (outer_idx, outer_input) in outer_node
        .get("inputs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        if !outer_input.is_object() {
            continue;
        }
        let Some(name) = outer_input.get("name") else {
            continue;
        };
        if let Some((sg_idx, _)) = sg_inputs
            .iter()
            .enumerate()
            .find(|(_, inp)| values_eq_loose(inp.get("name").unwrap_or(&Value::Null), name))
        {
            if let (Ok(outer), Ok(inner)) = (i64::try_from(outer_idx), i64::try_from(sg_idx)) {
                mapping.insert(outer, inner);
            }
        }
    }
    mapping
}

/// 单实例展开产物：内联节点、新增链接、输入/输出边界映射。
pub(super) type ExpandedSubgraph = (
    Vec<Value>,
    Vec<Value>,
    BTreeMap<i64, Vec<InnerEndpoint>>,
    OutputSources,
);

/// 展开单个子图实例：分配新链接 id、记录输入/输出边界映射、内联节点与
/// 链接。
fn expand_one_subgraph(
    outer_node: &Value,
    sg_def: &Value,
    existing_links: &[Value],
) -> ExpandedSubgraph {
    let outer_id = py_str(outer_node.get("id"));
    let internal_nodes: Vec<&Value> = sg_def
        .get("nodes")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|v| v.is_object()).collect())
        .unwrap_or_default();
    let internal_links: Vec<&Value> = sg_def
        .get("links")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|v| v.is_object()).collect())
        .unwrap_or_default();

    // 内部链接 id 可能与外层冲突：从现有最大 id 之上重新分配。
    let max_link_id = existing_links
        .iter()
        .filter(|l| l.is_array())
        .filter_map(|l| l.get(0).and_then(as_int))
        .max()
        .unwrap_or(0);
    let mut next_id = max_link_id + 1;

    let mut link_id_remap: BTreeMap<i64, i64> = BTreeMap::new();
    let mut internal_link_map: BTreeMap<i64, &Value> = BTreeMap::new();
    for link in internal_links.iter().copied() {
        let Some(old_id) = link.get("id").and_then(as_int) else {
            continue;
        };
        link_id_remap.insert(old_id, next_id);
        internal_link_map.insert(old_id, link);
        next_id += 1;
    }

    let mut input_targets: BTreeMap<i64, Vec<(Value, Value)>> = BTreeMap::new();
    for (idx, in_def) in sg_def
        .get("inputs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        if !in_def.is_object() {
            continue;
        }
        let mut targets = Vec::new();
        for lid in in_def
            .get("linkIds")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(lid) = as_int(lid) else {
                continue;
            };
            if let Some(link) = internal_link_map.get(&lid) {
                targets.push((
                    link.get("target_id").cloned().unwrap_or(Value::Null),
                    link.get("target_slot").cloned().unwrap_or(Value::Null),
                ));
            }
        }
        if !targets.is_empty() {
            if let Ok(idx) = i64::try_from(idx) {
                input_targets.insert(idx, targets);
            }
        }
    }

    let mut output_sources: Vec<((Value, Value), i64)> = Vec::new();
    for (idx, out_def) in sg_def
        .get("outputs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        if !out_def.is_object() {
            continue;
        }
        let Ok(idx) = i64::try_from(idx) else {
            continue;
        };
        for lid in out_def
            .get("linkIds")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(lid) = as_int(lid) else {
                continue;
            };
            if let Some(link) = internal_link_map.get(&lid) {
                let key = (
                    link.get("origin_id").cloned().unwrap_or(Value::Null),
                    link.get("origin_slot").cloned().unwrap_or(Value::Null),
                );
                upsert_source(&mut output_sources, key, idx);
            }
        }
    }

    let mut expanded_nodes: Vec<Value> = Vec::with_capacity(internal_nodes.len());
    for inner in internal_nodes.iter().copied() {
        let mut expanded = inner.clone();
        if let Some(obj) = expanded.as_object_mut() {
            obj.insert(
                "id".into(),
                Value::String(format!("{outer_id}:{}", id_key(inner))),
            );
            if let Some(inputs) = obj.get_mut("inputs").and_then(Value::as_array_mut) {
                for inp in inputs.iter_mut() {
                    rewrite_internal_input(inp, &internal_link_map, &link_id_remap);
                }
            }
        }
        expanded_nodes.push(expanded);
    }

    let is_sentinel = |v: Option<&Value>| {
        v.and_then(as_int)
            .is_some_and(|id| id == SUBGRAPH_INPUT_NODE_ID || id == SUBGRAPH_OUTPUT_NODE_ID)
    };
    let mut expanded_links: Vec<Value> = Vec::new();
    for link in internal_links.iter() {
        if is_sentinel(link.get("origin_id")) || is_sentinel(link.get("target_id")) {
            continue;
        }
        let Some(old_id) = link.get("id").and_then(as_int) else {
            continue;
        };
        let new_id = link_id_remap.get(&old_id).copied().unwrap_or(old_id);
        expanded_links.push(serde_json::json!([
            new_id,
            format!("{outer_id}:{}", py_str(link.get("origin_id"))),
            link.get("origin_slot").cloned().unwrap_or(Value::Null),
            format!("{outer_id}:{}", py_str(link.get("target_id"))),
            link.get("target_slot").cloned().unwrap_or(Value::Null),
            link.get("type").cloned().unwrap_or(Value::Null),
        ]));
    }

    (
        expanded_nodes,
        expanded_links,
        input_targets,
        output_sources,
    )
}

/// dict 覆盖语义：同键更新保留原插入位置，新键追加。
fn upsert_source(list: &mut Vec<((Value, Value), i64)>, key: (Value, Value), value: i64) {
    if let Some(entry) = list
        .iter_mut()
        .find(|((id, slot), _)| values_eq_loose(id, &key.0) && values_eq_loose(slot, &key.1))
    {
        entry.1 = value;
    } else {
        list.push((key, value));
    }
}

/// 展开后内部节点的输入 link 重写：指向哨兵 -10 的置空等待外链回接，
/// 其余按新 id 重映射。
fn rewrite_internal_input(
    input_info: &mut Value,
    internal_link_map: &BTreeMap<i64, &Value>,
    link_id_remap: &BTreeMap<i64, i64>,
) {
    let Some(link_id) = input_info.get("link").and_then(as_int) else {
        return;
    };
    let Some(link) = internal_link_map.get(&link_id) else {
        return;
    };
    let origin = link.get("origin_id").and_then(as_int);
    if origin == Some(SUBGRAPH_INPUT_NODE_ID) {
        if let Some(obj) = input_info.as_object_mut() {
            obj.insert("link".into(), Value::Null);
        }
    } else if let Some(new_id) = link_id_remap.get(&link_id) {
        if let Some(obj) = input_info.as_object_mut() {
            obj.insert("link".into(), Value::from(*new_id));
        }
    }
}

/// 把跨越子图边界的链接端点解析到内部节点，并回写展开节点的 input.link。
pub(super) fn rewrite_links_for_subgraphs(
    links: Vec<Value>,
    ctx: &SubgraphCtx,
    nodes: &mut [Value],
) -> Vec<Value> {
    if ctx.output_sources.is_empty() && ctx.input_targets.is_empty() {
        return links;
    }
    let mut node_input_updates: BTreeMap<String, Vec<(Value, Value)>> = BTreeMap::new();
    let mut updated: Vec<Value> = Vec::with_capacity(links.len());
    for link in links {
        let Some(arr) = link.as_array().cloned() else {
            updated.push(link);
            continue;
        };
        if arr.len() < 6 {
            updated.push(link);
            continue;
        }
        let link_id = arr[0].clone();
        let (src_id, src_slot) = (arr[1].clone(), arr[2].clone());
        let (tgt_id, tgt_slot) = (arr[3].clone(), arr[4].clone());
        let link_type = arr[5].clone();

        let src_id_str = py_str(Some(&src_id));
        let (src_id_out, src_slot_out) = resolve_subgraph_output(&src_id_str, &src_slot, ctx, 0);

        let tgt_id_str = py_str(Some(&tgt_id));
        let all_targets = resolve_subgraph_input_all(&tgt_id_str, &tgt_slot, ctx, 0);
        // 记录所有目标的输入槽重写（一个外层输入可能扇出到多个内部节点）。
        for (resolved_tgt_id, resolved_tgt_slot) in &all_targets {
            let resolved_id_str = py_str(Some(resolved_tgt_id));
            if resolved_id_str != tgt_id_str {
                node_input_updates
                    .entry(resolved_id_str)
                    .or_default()
                    .push((resolved_tgt_slot.clone(), link_id.clone()));
            }
        }
        let (first_tgt_id, first_tgt_slot) = &all_targets[0];
        updated.push(serde_json::json!([
            link_id,
            src_id_out,
            src_slot_out,
            first_tgt_id.clone(),
            first_tgt_slot.clone(),
            link_type
        ]));
    }

    // 回写展开后内部节点的 input.link。
    for node in nodes.iter_mut() {
        let node_id = id_key(node);
        let Some(slot_to_link) = node_input_updates.get(&node_id) else {
            continue;
        };
        let Some(inputs) = node.get_mut("inputs").and_then(Value::as_array_mut) else {
            continue;
        };
        for (slot_idx, input_info) in inputs.iter_mut().enumerate() {
            let idx_val = Value::from(slot_idx as i64);
            if let Some((_, link_id)) = slot_to_link
                .iter()
                .find(|(slot, _)| values_eq_loose(slot, &idx_val))
            {
                if let Some(obj) = input_info.as_object_mut() {
                    obj.insert("link".into(), link_id.clone());
                }
            }
        }
    }
    updated
}

/// 解析子图输出端点到最终内部源。
pub(super) fn resolve_subgraph_output(
    node_id_str: &str,
    slot: &Value,
    ctx: &SubgraphCtx,
    depth: usize,
) -> (Value, Value) {
    if depth > MAX_RESOLUTION_DEPTH {
        return (Value::String(node_id_str.to_string()), slot.clone());
    }
    let Some(mapping) = ctx.output_sources.get(node_id_str) else {
        return (Value::String(node_id_str.to_string()), slot.clone());
    };
    for ((internal_node, internal_slot), out_slot) in mapping {
        if values_eq_loose(&Value::from(*out_slot), slot) {
            let new_id = format!("{node_id_str}:{}", py_str(Some(internal_node)));
            return resolve_subgraph_output(&new_id, internal_slot, ctx, depth + 1);
        }
    }
    (Value::String(node_id_str.to_string()), slot.clone())
}

/// 解析子图输入端点为全部内部目标。
pub(super) fn resolve_subgraph_input_all(
    node_id_str: &str,
    slot: &Value,
    ctx: &SubgraphCtx,
    depth: usize,
) -> Vec<(Value, Value)> {
    if depth > MAX_RESOLUTION_DEPTH {
        return vec![(Value::String(node_id_str.to_string()), slot.clone())];
    }
    let Some(mapping) = ctx.input_targets.get(node_id_str) else {
        return vec![(Value::String(node_id_str.to_string()), slot.clone())];
    };

    // slot 先经名称错位映射调整为子图输入槽序号。
    let outer_map = ctx.outer_to_input_idx.get(node_id_str);
    let slot_key = int_key_loose(slot);
    let sg_input_idx = match (outer_map, slot_key) {
        (Some(map), Some(key)) => map.get(&key).copied(),
        _ => None,
    };
    let lookup_key = sg_input_idx.or(slot_key);
    let Some(targets) = lookup_key.and_then(|k| mapping.get(&k)) else {
        return vec![(Value::String(node_id_str.to_string()), slot.clone())];
    };

    let mut out: Vec<(Value, Value)> = Vec::new();
    for (internal_node, internal_slot) in targets {
        let new_id = format!("{node_id_str}:{}", py_str(Some(internal_node)));
        out.extend(resolve_subgraph_input_all(
            &new_id,
            internal_slot,
            ctx,
            depth + 1,
        ));
    }
    if out.is_empty() {
        vec![(Value::String(node_id_str.to_string()), slot.clone())]
    } else {
        out
    }
}
