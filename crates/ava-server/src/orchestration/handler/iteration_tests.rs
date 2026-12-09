//! `iteration` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use crate::orchestration::model::{Node, Position};
use serde_json::json;

fn node(id: &str, node_type: NodeType, parent_id: Option<&str>) -> Node {
    Node {
        id: id.to_string(),
        node_type,
        label: id.to_string(),
        config: None,
        position: Position { x: 0.0, y: 0.0 },
        metadata: None,
        parent_id: parent_id.map(String::from),
    }
}

fn edge(id: &str, source: &str, target: &str) -> Edge {
    Edge {
        id: id.to_string(),
        source: source.to_string(),
        target: target.to_string(),
        label: None,
        source_port: None,
        target_port: None,
        is_back_edge: None,
    }
}

#[test]
fn subgraph_of_filters_by_parent_and_edges() {
    let graph = OrchestrationGraph {
        version: 1,
        nodes: vec![
            node("start", NodeType::Start, None),
            node("iter_1", NodeType::Iteration, None),
            node("iter_start", NodeType::IterationStart, Some("iter_1")),
            node("llm_1", NodeType::Llm, Some("iter_1")),
            node("end", NodeType::End, None),
        ],
        edges: vec![
            edge("e1", "start", "iter_1"),
            edge("e2", "iter_start", "llm_1"),
            edge("e3", "iter_1", "end"),
        ],
        ..Default::default()
    };
    let sub = subgraph_of(&graph, "iter_1");
    assert_eq!(sub.nodes.len(), 2);
    assert!(sub
        .nodes
        .iter()
        .all(|n| n.parent_id.as_deref() == Some("iter_1")));
    // 只有容器内部边（iter_start→llm_1）进子图；主图边（start→iter_1 /
    // iter_1→end）不进。
    assert_eq!(sub.edges.len(), 1);
    assert_eq!(sub.edges[0].source, "iter_start");

    // 跨边界边（start→llm_1）被过滤（validate_containers 拒绝；运行时兜底）。
    let graph2 = OrchestrationGraph {
        edges: vec![
            edge("e2", "iter_start", "llm_1"),
            edge("e4", "start", "llm_1"),
        ],
        ..graph
    };
    let sub2 = subgraph_of(&graph2, "iter_1");
    assert_eq!(sub2.edges.len(), 1);
    assert_eq!(sub2.edges[0].id, "e2");
}

#[test]
fn resolve_path_traverses_dot_segments() {
    let pool: HashMap<String, Value> = HashMap::from([
        (
            "agent_1".to_string(),
            json!({ "text": "你好", "usage": { "total_tokens": 5 } }),
        ),
        ("iter_start".to_string(), json!({ "item": 1, "index": 0 })),
    ]);
    assert_eq!(resolve_path(&pool, "agent_1.text"), Some(&json!("你好")));
    assert_eq!(
        resolve_path(&pool, "agent_1.usage.total_tokens"),
        Some(&json!(5))
    );
    assert_eq!(resolve_path(&pool, "iter_start.item"), Some(&json!(1)));
    // 模板包裹兼容。
    assert_eq!(
        resolve_path(&pool, "{{#agent_1.text#}}"),
        Some(&json!("你好"))
    );
    // 缺失路径。
    assert!(resolve_path(&pool, "agent_1.missing").is_none());
    assert!(resolve_path(&pool, "ghost.text").is_none());
}

#[test]
fn gather_round_inputs_keys_by_target_port_or_source() {
    let sub = OrchestrationGraph {
        version: 1,
        nodes: vec![
            node("iter_start", NodeType::IterationStart, Some("iter_1")),
            node("llm_1", NodeType::Llm, Some("iter_1")),
        ],
        edges: vec![
            edge("e2", "iter_start", "llm_1"),
            Edge {
                target_port: Some("ctx".to_string()),
                ..edge("e3", "iter_start", "llm_1")
            },
        ],
        ..Default::default()
    };
    let pool: HashMap<String, Value> =
        HashMap::from([("iter_start".to_string(), json!({ "item": "a", "index": 0 }))]);
    let input = gather_round_inputs(&sub, "llm_1", &pool);
    assert_eq!(
        input["inputs"]["iter_start"],
        json!({ "item": "a", "index": 0 })
    );
    assert_eq!(input["inputs"]["ctx"], json!({ "item": "a", "index": 0 }));
    assert_eq!(
        input["__meta"]["nodes"]["iter_start"]["label"],
        "iter_start"
    );
}

#[test]
fn flatten_logic_reference() {
    // 聚合拍平语义参考实现（run_iteration 内联逻辑的对齐锚点）：
    // 轮输出 [ [1,2], "x", [3] ] + flatten → [1,2,"x",3]。
    let collected = vec![json!([1, 2]), json!("x"), json!([3])];
    let mut flat: Vec<Value> = Vec::new();
    for v in collected {
        match v {
            Value::Array(arr) => flat.extend(arr),
            other => flat.push(other),
        }
    }
    assert_eq!(flat, vec![json!(1), json!(2), json!("x"), json!(3)]);
}
