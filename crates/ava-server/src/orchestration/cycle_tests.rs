//! `cycle` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use crate::orchestration::model::{Edge, Node, NodeType, Position};

fn make_node(id: &str) -> Node {
    Node {
        id: id.to_string(),
        node_type: NodeType::Agent,
        label: id.to_string(),
        config: None,
        position: Position { x: 0.0, y: 0.0 },
        metadata: None,
        parent_id: None,
    }
}

fn make_edge(id: &str, source: &str, target: &str, is_back: bool) -> Edge {
    Edge {
        id: id.to_string(),
        source: source.to_string(),
        target: target.to_string(),
        label: None,
        source_port: None,
        target_port: None,
        is_back_edge: Some(is_back),
    }
}

#[test]
fn dag_no_cycle() {
    let graph = OrchestrationGraph {
        version: 1,
        nodes: vec![make_node("a"), make_node("b"), make_node("c")],
        edges: vec![
            make_edge("e1", "a", "b", false),
            make_edge("e2", "b", "c", false),
        ],
        ..Default::default()
    };
    assert!(detect_cycle(&graph).is_ok());
}

#[test]
fn illegal_cycle_detected() {
    let graph = OrchestrationGraph {
        version: 1,
        nodes: vec![make_node("a"), make_node("b"), make_node("c")],
        edges: vec![
            make_edge("e1", "a", "b", false),
            make_edge("e2", "b", "c", false),
            make_edge("e3", "c", "a", false),
        ],
        ..Default::default()
    };
    assert!(detect_cycle(&graph).is_err());
}

#[test]
fn back_edge_skipped() {
    // c -> a 为 back 边（合法 Loop 回边），整体无环。
    let graph = OrchestrationGraph {
        version: 1,
        nodes: vec![make_node("a"), make_node("b"), make_node("c")],
        edges: vec![
            make_edge("e1", "a", "b", false),
            make_edge("e2", "b", "c", false),
            make_edge("e3", "c", "a", true),
        ],
        ..Default::default()
    };
    assert!(detect_cycle(&graph).is_ok());
}

#[test]
fn empty_graph_ok() {
    assert!(detect_cycle(&OrchestrationGraph::default()).is_ok());
}

#[test]
fn dangling_edge_ignored() {
    let graph = OrchestrationGraph {
        version: 1,
        nodes: vec![make_node("a")],
        edges: vec![make_edge("e1", "a", "nonexistent", false)],
        ..Default::default()
    };
    assert!(detect_cycle(&graph).is_ok());
}
