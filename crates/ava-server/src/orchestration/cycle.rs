//! 图环检测（Kahn 拓扑排序）。
//!
//! 在 `run_to_node` 入口处调用，执行前检测非法环。`Edge.is_back_edge == Some(true)`
//! 的 Loop 回边豁免（合法循环），其余边参与入度计算；处理节点数 < 总节点数即存在环。

use super::model::OrchestrationGraph;
use std::collections::{HashMap, VecDeque};

/// 检测图中是否存在非法环（忽略 back 边）。
pub fn detect_cycle(graph: &OrchestrationGraph) -> Result<(), String> {
    let node_ids: Vec<&str> = graph.nodes.iter().map(|n| n.id.as_str()).collect();
    let node_count = node_ids.len();
    if node_count == 0 {
        return Ok(());
    }

    // 1. 邻接表与入度表（仅统计非 back 边）。
    let mut adjacency: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut in_degree: HashMap<&str, usize> = HashMap::new();
    for id in &node_ids {
        adjacency.entry(id).or_default();
        in_degree.entry(id).or_insert(0);
    }
    for edge in &graph.edges {
        if edge.is_back_edge.unwrap_or(false) {
            continue;
        }
        // 悬空边（source/target 不在节点集合）忽略。
        if let (Some(succs), Some(deg)) = (
            adjacency.get_mut(edge.source.as_str()),
            in_degree.get_mut(edge.target.as_str()),
        ) {
            succs.push(edge.target.as_str());
            *deg += 1;
        }
    }

    // 2. Kahn：入度 0 入队，出队递减后继入度。
    let mut queue: VecDeque<&str> = in_degree
        .iter()
        .filter(|(_, &deg)| deg == 0)
        .map(|(&id, _)| id)
        .collect();
    let mut processed = 0usize;
    while let Some(node_id) = queue.pop_front() {
        processed += 1;
        if let Some(successors) = adjacency.get(node_id) {
            for &succ in successors {
                if let Some(deg) = in_degree.get_mut(succ) {
                    *deg -= 1;
                    if *deg == 0 {
                        queue.push_back(succ);
                    }
                }
            }
        }
    }

    // 3. 处理数 < 总数 → 有环。
    if processed < node_count {
        let cyclic_nodes: Vec<String> = node_ids
            .iter()
            .filter_map(|&id| in_degree.get(id).filter(|&&deg| deg > 0).map(|_| id))
            .map(String::from)
            .collect();
        Err(format!(
            "图中存在非法环（节点: [{}]）。若为 Loop 回边，请标记 is_back_edge=true。",
            cyclic_nodes.join(", ")
        ))
    } else {
        Ok(())
    }
}

#[cfg(test)]
#[path = "cycle_tests.rs"]
mod tests;
