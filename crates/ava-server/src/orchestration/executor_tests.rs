//! `executor` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::super::model::{Node, OrchestrationGraph, Position};
use super::*;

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

fn make_edge(id: &str, source: &str, target: &str) -> Edge {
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

/// 进度心跳发射器：NodeDelta 事件携带节点 id、自增 seq 与换行结尾文案
/// （前端流式预览区逐行追加）。
#[test]
fn node_delta_emitter_broadcasts_sequenced_heartbeats() {
    let (tx, mut rx) = broadcast::channel(8);
    let emit = node_delta_emitter(&tx, "comfy_1");
    emit("生成中… 已等待 10 秒");
    emit("生成中… 已等待 20 秒（队列剩余 1）");
    for (expect_seq, expect_text) in [
        (0, "生成中… 已等待 10 秒\n"),
        (1, "生成中… 已等待 20 秒（队列剩余 1）\n"),
    ] {
        match rx.try_recv().expect("心跳事件应可达") {
            OrchestrationEvent::NodeDelta {
                node_id,
                seq,
                delta,
            } => {
                assert_eq!(node_id, "comfy_1");
                assert_eq!(seq, expect_seq);
                assert_eq!(delta, expect_text);
            }
            other => panic!("意外事件形态: {other:?}"),
        }
    }
}

/// 菱形图：A→(B,C)→D。
fn diamond_graph() -> OrchestrationGraph {
    OrchestrationGraph {
        version: 1,
        nodes: vec![
            make_node("a"),
            make_node("b"),
            make_node("c"),
            make_node("d"),
        ],
        edges: vec![
            make_edge("e1", "a", "b"),
            make_edge("e2", "a", "c"),
            make_edge("e3", "b", "d"),
            make_edge("e4", "c", "d"),
        ],
        ..Default::default()
    }
}

#[test]
fn on_error_port_constant() {
    assert_eq!(ON_ERROR_PORT, "__on_error__");
}

#[test]
fn inject_named_spaces_seeds_env_and_conversation() {
    let graph = OrchestrationGraph {
        environment_variables: vec![super::super::model::EnvVar {
            name: "api_base".into(),
            value: serde_json::json!("http://x"),
        }],
        ..Default::default()
    };
    let mut node_outputs = HashMap::from([("stale".to_string(), serde_json::json!("old"))]);
    inject_named_spaces(
        &mut node_outputs,
        &graph,
        &HashMap::from([("count".to_string(), serde_json::json!(3))]),
    );
    assert_eq!(
        node_outputs.get(ENV_NODE_ID),
        Some(&serde_json::json!({"api_base": "http://x"}))
    );
    assert_eq!(
        node_outputs.get(CONVERSATION_NODE_ID),
        Some(&serde_json::json!({"count": 3}))
    );
    // 已有节点输出不受影响。
    assert_eq!(node_outputs.get("stale"), Some(&serde_json::json!("old")));
}

#[test]
fn inject_named_spaces_overrides_stale_seeded_entries() {
    // 增量播种的旧命名空间条目被当前定义覆盖（不携带陈旧值）。
    let mut node_outputs = HashMap::from([
        (
            ENV_NODE_ID.to_string(),
            serde_json::json!({"api_base": "http://old"}),
        ),
        (
            CONVERSATION_NODE_ID.to_string(),
            serde_json::json!({"count": 99}),
        ),
    ]);
    inject_named_spaces(
        &mut node_outputs,
        &OrchestrationGraph::default(),
        &HashMap::new(),
    );
    assert_eq!(node_outputs.get(ENV_NODE_ID), Some(&serde_json::json!({})));
    assert_eq!(
        node_outputs.get(CONVERSATION_NODE_ID),
        Some(&serde_json::json!({}))
    );
}

#[test]
fn schedule_diamond_in_degree() {
    // 汇聚节点 D 入度 = 2（B、C 两个来源）。
    let (outgoing, pending, _) = build_schedule(&diamond_graph());
    assert_eq!(pending.get("d"), Some(&2));
    assert_eq!(pending.get("b"), Some(&1));
    assert_eq!(outgoing.get("a").map(Vec::len), Some(2));
}

/// 双支路图：s→a→b；s→c→d（两条独立支路共享根 s）。
fn dual_branch_graph() -> OrchestrationGraph {
    OrchestrationGraph {
        version: 1,
        nodes: vec![
            make_node("s"),
            make_node("a"),
            make_node("b"),
            make_node("c"),
            make_node("d"),
        ],
        edges: vec![
            make_edge("e1", "s", "a"),
            make_edge("e2", "a", "b"),
            make_edge("e3", "s", "c"),
            make_edge("e4", "c", "d"),
        ],
        ..Default::default()
    }
}

#[test]
fn ancestor_scope_prunes_unrelated_branch() {
    // target=b：scope 只含 s/a/b，另一支路 c/d 不在范围。
    let scope = ancestor_scope(&dual_branch_graph(), "b");
    assert_eq!(
        scope,
        HashSet::from(["s".to_string(), "a".to_string(), "b".to_string()])
    );
    // target=d：scope 只含 s/c/d。
    let scope = ancestor_scope(&dual_branch_graph(), "d");
    assert_eq!(
        scope,
        HashSet::from(["s".to_string(), "c".to_string(), "d".to_string()])
    );
}

#[test]
fn ancestor_scope_root_and_unknown_target() {
    // 根节点：scope 仅自身。
    let scope = ancestor_scope(&dual_branch_graph(), "s");
    assert_eq!(scope, HashSet::from(["s".to_string()]));
    // 不存在的 target：空 scope（run_to_node 已有前置存在性校验，此处防御）。
    assert!(ancestor_scope(&dual_branch_graph(), "ghost").is_empty());
}

#[test]
fn ancestor_scope_skips_back_edge() {
    // Loop：s→l；l→x；x→l（back 边）。target=l 的祖先只回溯正向入边 s，
    // 不把 Loop 体 x 拉进执行范围。
    let mut back = make_edge("e3", "x", "l");
    back.is_back_edge = Some(true);
    let graph = OrchestrationGraph {
        version: 1,
        nodes: vec![make_node("s"), make_node("l"), make_node("x")],
        edges: vec![make_edge("e1", "s", "l"), make_edge("e2", "l", "x"), back],
        ..Default::default()
    };
    let scope = ancestor_scope(&graph, "l");
    assert_eq!(scope, HashSet::from(["s".to_string(), "l".to_string()]));
}

#[test]
fn schedule_back_edge_and_dangling_ignored() {
    // back 边不计入度；悬空边忽略；同来源多端口去重计 1。
    let mut back = make_edge("e3", "l", "b");
    back.is_back_edge = Some(true);
    let mut dangling = make_edge("e4", "a", "ghost");
    dangling.target = "ghost".to_string();
    let mut dual_port = make_edge("e5", "a", "x");
    dual_port.source_port = Some("IF".to_string());
    let mut dual_port2 = make_edge("e6", "a", "x");
    dual_port2.source_port = Some("ELSE".to_string());
    let graph = OrchestrationGraph {
        version: 1,
        nodes: vec![
            make_node("a"),
            make_node("b"),
            make_node("l"),
            make_node("x"),
        ],
        edges: vec![
            make_edge("e1", "a", "b"),
            back,
            dangling,
            dual_port,
            dual_port2,
        ],
        ..Default::default()
    };
    let (_, pending, _) = build_schedule(&graph);
    assert_eq!(pending.get("b"), Some(&1));
    assert_eq!(pending.get("x"), Some(&1), "同来源 IF/ELSE 去重计 1");
    assert!(!pending.contains_key("ghost"));
}

#[test]
fn activation_joins_on_last_decrement() {
    // 菱形汇聚：B 完成后 D 不入队（入度 2→1）；C 完成后归零入队一次。
    let (outgoing, mut pending, _) = build_schedule(&diamond_graph());
    let no_match = HashSet::new();

    let targets = activation_targets(
        outgoing.get("b").unwrap(),
        &no_match,
        &mut pending,
        &HashSet::new(),
    );
    assert!(targets.is_empty(), "入度未归零不入队");
    assert_eq!(pending.get("d"), Some(&1));

    let targets = activation_targets(
        outgoing.get("c").unwrap(),
        &no_match,
        &mut pending,
        &HashSet::new(),
    );
    assert_eq!(targets, vec![("d".to_string(), false)]);
    assert_eq!(pending.get("d"), Some(&0));
}

#[test]
fn activation_matched_port_filter() {
    // 声明 __matched_port 后仅对应端口出边激活（Router IF/ELSE 分支）。
    let mut if_edge = make_edge("e1", "r", "x");
    if_edge.source_port = Some("IF".to_string());
    let mut else_edge = make_edge("e2", "r", "y");
    else_edge.source_port = Some("ELSE".to_string());
    let mut pending = HashMap::new();
    pending.insert("x".to_string(), 1);
    pending.insert("y".to_string(), 1);
    let matched: HashSet<String> = ["IF".to_string()].into_iter().collect();

    let targets = activation_targets(
        &[if_edge, else_edge],
        &matched,
        &mut pending,
        &HashSet::new(),
    );
    assert_eq!(targets, vec![("x".to_string(), false)]);
    assert_eq!(pending.get("y"), Some(&1), "未激活分支的目标不递减");
}

#[test]
fn activation_no_match_only_portless_edges() {
    // 未声明 __matched_port 时仅无端口标注的边激活（既有画布约定）。
    let mut ported = make_edge("e1", "n", "x");
    ported.source_port = Some("content".to_string());
    let plain = make_edge("e2", "n", "y");
    let mut pending = HashMap::new();
    pending.insert("x".to_string(), 1);
    pending.insert("y".to_string(), 1);

    let targets = activation_targets(
        &[ported, plain],
        &HashSet::new(),
        &mut pending,
        &HashSet::new(),
    );
    assert_eq!(targets, vec![("y".to_string(), false)]);
    assert_eq!(pending.get("x"), Some(&1));
}

#[test]
fn activation_back_edge_reentry() {
    // back 边绕过入度直接重入，且要求重置缓存。
    let mut back = make_edge("e1", "l", "b");
    back.is_back_edge = Some(true);
    let mut pending = HashMap::new();

    let targets = activation_targets(&[back], &HashSet::new(), &mut pending, &HashSet::new());
    assert_eq!(targets, vec![("b".to_string(), true)]);
    assert!(!pending.contains_key("b"), "back 边不参与入度计数");
}

#[test]
fn activation_underflow_is_reentry() {
    // 入度下溢（目标已完成）视为 Loop 重入：入队 + 要求重置。
    let edge = make_edge("e1", "b", "d");
    let mut pending = HashMap::new();

    let targets = activation_targets(&[edge], &HashSet::new(), &mut pending, &HashSet::new());
    assert_eq!(targets, vec![("d".to_string(), true)]);
}

#[test]
fn activation_dedupes_same_target_per_event() {
    // 同一完成事件内同一目标只递减/入队一次（同来源双端口同时命中；
    // 入度按来源去重计 1，若不去重会下溢误判重入重置缓存）。
    let mut e1 = make_edge("e1", "a", "d");
    e1.source_port = Some("p1".to_string());
    let mut e2 = make_edge("e2", "a", "d");
    e2.source_port = Some("p2".to_string());
    let mut pending = HashMap::new();
    pending.insert("d".to_string(), 1);
    let matched: HashSet<String> = ["p1".to_string(), "p2".to_string()].into_iter().collect();

    let targets = activation_targets(&[e1, e2], &matched, &mut pending, &HashSet::new());
    assert_eq!(targets, vec![("d".to_string(), false)]);
    assert_eq!(pending.get("d"), Some(&0), "只递减一次");
}

#[test]
fn edge_activates_plain_edge_always_fires() {
    // 无端口边是执行顺序边，恒激活——即使输出声明了 __matched_port
    // （Start/Assign/Aggregator 输出带命中端口，但其出边只表达执行顺序）。
    let edge = make_edge("e1", "a", "b");
    assert!(edge_activates(&edge, &HashSet::new()));
    assert!(edge_activates(
        &edge,
        &["content".to_string()].into_iter().collect()
    ));
}

#[test]
fn edge_activates_ported_edge_requires_match() {
    // 带端口边仅当输出命中该端口时激活：分支命中激活、未命中/未声明不激活。
    let mut edge = make_edge("e1", "a", "b");
    edge.source_port = Some("ELSE".to_string());
    assert!(edge_activates(
        &edge,
        &["ELSE".to_string()].into_iter().collect()
    ));
    assert!(!edge_activates(
        &edge,
        &["br_a".to_string()].into_iter().collect()
    ));
    assert!(!edge_activates(&edge, &HashSet::new()));
}

#[test]
fn schedule_aggregator_is_naturally_wait_any() {
    // Aggregator 多分支汇入：入度钳制为 1（首达即执行，迟到分支吸收），
    // 否则互斥分支汇入时未执行分支永不到达，聚合器死锁 pending。
    let agg = make_node("agg");
    let mut agg = agg;
    agg.node_type = NodeType::Aggregator;
    let graph = OrchestrationGraph {
        version: 1,
        nodes: vec![make_node("b"), make_node("c"), agg],
        edges: vec![make_edge("e1", "b", "agg"), make_edge("e2", "c", "agg")],
        ..Default::default()
    };
    let (_, pending, wait_any) = build_schedule(&graph);
    assert_eq!(pending.get("agg"), Some(&1), "Aggregator 入度钳制为 1");
    assert!(wait_any.contains("agg"));
}

#[test]
fn schedule_wait_any_join_clamps_pending() {
    // Join WaitAny：入度钳制为 1，wait_any 集合收录该节点。
    let join = Node {
        node_type: NodeType::Join,
        config: Some(serde_json::json!({"strategy": "wait_any"})),
        ..make_node("d")
    };
    let graph = OrchestrationGraph {
        version: 1,
        nodes: vec![make_node("b"), make_node("c"), join],
        edges: vec![make_edge("e1", "b", "d"), make_edge("e2", "c", "d")],
        ..Default::default()
    };
    let (_, pending, wait_any) = build_schedule(&graph);
    assert_eq!(pending.get("d"), Some(&1), "WaitAny 入度钳制为 1");
    assert!(wait_any.contains("d"));
}

#[test]
fn activation_wait_any_enqueues_once_absorbs_late_arrivals() {
    // 首个上游到达：入队（正常非重入）；迟到分支到达：吸收（不入队不重跑）。
    let e1 = make_edge("e1", "b", "d");
    let e2 = make_edge("e2", "c", "d");
    let wait_any: HashSet<String> = ["d".to_string()].into_iter().collect();
    let mut pending = HashMap::new();
    pending.insert("d".to_string(), 1);

    let targets = activation_targets(&[e1], &HashSet::new(), &mut pending, &wait_any);
    assert_eq!(targets, vec![("d".to_string(), false)], "首个到达入队");

    let targets = activation_targets(&[e2], &HashSet::new(), &mut pending, &wait_any);
    assert!(targets.is_empty(), "迟到分支被吸收");
    assert_eq!(pending.get("d"), Some(&0));
}

#[test]
fn seed_roots_skips_container_children() {
    // 迭代容器子节点（parent_id 非空）不入主循环根队列——入度 0 的
    // iteration_start 只能由容器逐轮注入输出，独立执行必失败。
    let mut child = make_node("iter1_s");
    child.node_type = NodeType::IterationStart;
    child.parent_id = Some("iter1".into());
    let graph = OrchestrationGraph {
        nodes: vec![
            make_node("start"),
            make_node("iter1"),
            child,
            make_node("assign1"),
        ],
        edges: vec![make_edge("e1", "start", "assign1")],
        ..Default::default()
    };

    let (_, pending_inputs, _) = build_schedule(&graph);
    let roots: Vec<_> = GraphExecutor::seed_roots(&graph, &pending_inputs).collect();
    assert_eq!(
        roots,
        vec!["start".to_string(), "iter1".to_string()],
        "start/iter1 无前驱入根队列；assign1 入度 1；容器子节点被排除"
    );
}

#[test]
fn enqueue_targets_resets_reentry_only() {
    // 重入目标清除 Completed 缓存并入队；正常入队目标保留缓存（增量执行）。
    let mut run_state = RunState::default();
    for id in ["b", "d"] {
        run_state
            .node_status
            .insert(id.to_string(), NodeStatus::Completed);
        run_state
            .cache_versions
            .insert(id.to_string(), "v1".to_string());
        run_state
            .node_outputs
            .insert(id.to_string(), serde_json::json!({ "out": id }));
    }
    let mut ready_queue = VecDeque::new();

    enqueue_targets(
        &mut run_state,
        &mut ready_queue,
        vec![
            ("b".to_string(), true),  // 重入：应重置
            ("d".to_string(), false), // 正常归零：保留缓存
        ],
    );

    assert_eq!(run_state.node_status.get("b"), Some(&NodeStatus::Pending));
    assert!(!run_state.cache_versions.contains_key("b"));
    assert!(!run_state.node_outputs.contains_key("b"));
    assert_eq!(run_state.node_status.get("d"), Some(&NodeStatus::Completed));
    assert_eq!(
        run_state.cache_versions.get("d").map(String::as_str),
        Some("v1")
    );
    assert_eq!(
        ready_queue,
        VecDeque::from(["b".to_string(), "d".to_string()])
    );
}
