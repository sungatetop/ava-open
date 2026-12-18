//! `service` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use crate::orchestration::model::{Edge, Position};
use serde_json::json;
use serial_test::serial;

#[test]
#[serial]
fn usage_stats_maps_snapshot_fields() {
    let snapshot = crate::session_run::UsageSnapshot {
        input_tokens: 10,
        output_tokens: 5,
        cached_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cost_usd: 0.0,
    };
    let stats = UsageStats {
        prompt_tokens: snapshot.input_tokens,
        completion_tokens: snapshot.output_tokens,
        total_tokens: snapshot.input_tokens + snapshot.output_tokens,
    };
    assert_eq!(stats.total_tokens, 15);
}

fn start_node(config: Option<Value>) -> Node {
    Node {
        id: "start".to_string(),
        node_type: NodeType::Start,
        label: "开始".to_string(),
        config,
        position: Position { x: 0.0, y: 0.0 },
        metadata: None,
        parent_id: None,
    }
}

fn end_node() -> Node {
    Node {
        id: "end".to_string(),
        node_type: NodeType::End,
        label: "结束".to_string(),
        config: None,
        position: Position { x: 100.0, y: 0.0 },
        metadata: None,
        parent_id: None,
    }
}

/// 通用测试节点工厂（容器校验用：parent_id 可指定迭代容器）。
fn node_of(id: &str, node_type: NodeType, parent_id: Option<&str>) -> Node {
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

/// 合法迭代子图骨架：容器 + iteration_start + llm 子节点（容器内边）。
fn iteration_graph() -> OrchestrationGraph {
    OrchestrationGraph {
        version: 1,
        nodes: vec![
            start_node(None),
            node_of("iter_1", NodeType::Iteration, None),
            node_of("iter_start", NodeType::IterationStart, Some("iter_1")),
            node_of("llm_1", NodeType::Llm, Some("iter_1")),
            end_node(),
        ],
        edges: vec![
            Edge {
                id: "e1".to_string(),
                source: "start".to_string(),
                target: "iter_1".to_string(),
                label: None,
                source_port: None,
                target_port: None,
                is_back_edge: None,
            },
            Edge {
                id: "e2".to_string(),
                source: "iter_start".to_string(),
                target: "llm_1".to_string(),
                label: None,
                source_port: None,
                target_port: None,
                is_back_edge: None,
            },
            Edge {
                id: "e3".to_string(),
                source: "iter_1".to_string(),
                target: "end".to_string(),
                label: None,
                source_port: None,
                target_port: None,
                is_back_edge: None,
            },
        ],
        ..Default::default()
    }
}

fn skeleton_graph(start_config: Option<Value>) -> OrchestrationGraph {
    OrchestrationGraph {
        version: 1,
        nodes: vec![start_node(start_config), end_node()],
        edges: vec![Edge {
            id: "e1".to_string(),
            source: "start".to_string(),
            target: "end".to_string(),
            label: None,
            source_port: Some("content".to_string()),
            target_port: None,
            is_back_edge: None,
        }],
        ..Default::default()
    }
}

#[test]
#[serial]
fn extract_input_schema_reads_start_variables() {
    let graph = skeleton_graph(Some(json!({
        "variables": [
            { "name": "question", "label": "问题", "var_type": "text", "required": true },
            { "name": "photo", "label": "图片", "var_type": "image", "required": false }
        ]
    })));
    let schema = extract_input_schema(&graph);
    assert_eq!(schema.len(), 2);
    assert_eq!(schema[0].name, "question");
    assert!(schema[0].required);
    assert_eq!(
        schema[1].var_type,
        crate::orchestration::model::StartVarType::Image
    );
}

#[test]
#[serial]
fn extract_input_schema_defaults_empty() {
    // 无 variables 配置。
    assert!(extract_input_schema(&skeleton_graph(None)).is_empty());
    // variables 格式非法：回退空表（Start handler 运行时兜底）。
    assert!(extract_input_schema(&skeleton_graph(Some(json!({
        "variables": [{ "no_name": true }]
    }))))
    .is_empty());
}

/// 输入类测试节点工厂（label/config 可指定）。
fn input_node(id: &str, label: &str, node_type: NodeType, config: Option<Value>) -> Node {
    Node {
        id: id.to_string(),
        node_type,
        label: label.to_string(),
        config,
        position: Position { x: 0.0, y: 0.0 },
        metadata: None,
        parent_id: None,
    }
}

#[test]
#[serial]
fn extract_input_schema_appends_auto_input_nodes() {
    let mut graph = skeleton_graph(Some(json!({
        "variables": [{ "name": "question", "label": "问题", "var_type": "text", "required": true }]
    })));
    graph.nodes.push(input_node(
        "ti_1",
        "补充说明",
        NodeType::TextInput,
        Some(json!({ "content": "x" })),
    ));
    graph.nodes.push(input_node(
        "file_1",
        "  ",
        NodeType::File,
        Some(json!({ "file_path": "a.txt" })),
    ));
    graph.nodes.push(input_node(
        "img_1",
        "图片",
        NodeType::Image,
        Some(json!({ "file_path": "a.png" })),
    ));
    graph.nodes.push(input_node(
        "kb_1",
        "知识库",
        NodeType::KnowledgeBase,
        Some(json!({ "kb_id": "k" })),
    ));

    let schema = extract_input_schema(&graph);
    assert_eq!(schema.len(), 4);
    assert_eq!(schema[0].name, "question");
    assert_eq!(schema[1].name, "补充说明");
    assert_eq!(
        schema[1].target,
        Some(VarTarget::Config {
            node_id: "ti_1".into(),
            field: "content".into()
        })
    );
    assert_eq!(schema[1].var_type, StartVarType::Text);
    assert!(!schema[1].required);
    // label 空白回退 node_id。
    assert_eq!(schema[2].name, "file_1");
    assert_eq!(
        schema[2].target,
        Some(VarTarget::Config {
            node_id: "file_1".into(),
            field: "file_path".into()
        })
    );
    assert_eq!(schema[3].var_type, StartVarType::Image);
    // knowledge_base 不提取。
    assert!(schema.iter().all(|v| v.name != "知识库"));
}

#[test]
#[serial]
fn extract_input_schema_skips_name_conflicts() {
    // 与显式变量同名。
    let mut graph = skeleton_graph(Some(json!({
        "variables": [{ "name": "图片", "label": "图片", "var_type": "image", "required": false }]
    })));
    graph
        .nodes
        .push(input_node("img_1", "图片", NodeType::Image, None));
    // 自动节点间同名 + 与 Start 隐式 content 同名。
    graph
        .nodes
        .push(input_node("f_1", "文件", NodeType::File, None));
    graph
        .nodes
        .push(input_node("f_2", "文件", NodeType::File, None));
    graph
        .nodes
        .push(input_node("ti_1", "content", NodeType::TextInput, None));

    let names: Vec<String> = extract_input_schema(&graph)
        .into_iter()
        .map(|v| v.name)
        .collect();
    assert_eq!(names, ["图片", "文件"]);
}

#[test]
#[serial]
fn inject_auto_inputs_routes_provided_values() {
    let mut graph = skeleton_graph(None);
    graph
        .nodes
        .push(input_node("ti_1", "补充", NodeType::TextInput, None));
    graph.nodes.push(input_node(
        "f_1",
        "文件",
        NodeType::File,
        Some(json!({ "file_path": "old.txt" })),
    ));
    let schema = extract_input_schema(&graph);

    let injected = inject_auto_inputs(
        &graph,
        &schema,
        &json!({ "补充": "hello", "文件": "new.txt" }),
    )
    .unwrap();
    let ti = injected.nodes.iter().find(|n| n.id == "ti_1").unwrap();
    assert_eq!(ti.config.as_ref().unwrap()["content"], json!("hello"));
    let f = injected.nodes.iter().find(|n| n.id == "f_1").unwrap();
    assert_eq!(f.config.as_ref().unwrap()["file_path"], json!("new.txt"));
    // 原快照图不被修改。
    let f0 = graph.nodes.iter().find(|n| n.id == "f_1").unwrap();
    assert_eq!(f0.config.as_ref().unwrap()["file_path"], json!("old.txt"));

    // 未提供 / 显式 Null：不动图。
    let untouched = inject_auto_inputs(&graph, &schema, &json!({ "其他": 1 })).unwrap();
    let ti0 = untouched.nodes.iter().find(|n| n.id == "ti_1").unwrap();
    assert!(ti0.config.is_none());
    let nulled = inject_auto_inputs(&graph, &schema, &json!({ "补充": null })).unwrap();
    let ti1 = nulled.nodes.iter().find(|n| n.id == "ti_1").unwrap();
    assert!(ti1.config.is_none());
}

#[test]
#[serial]
fn inject_auto_inputs_rejects_type_mismatch() {
    let mut graph = skeleton_graph(None);
    graph
        .nodes
        .push(input_node("ti_1", "补充", NodeType::TextInput, None));
    let schema = extract_input_schema(&graph);
    let err = inject_auto_inputs(&graph, &schema, &json!({ "补充": 42 })).unwrap_err();
    assert!(err.contains("补充"), "unexpected error: {err}");
}

#[test]
#[serial]
fn inject_auto_inputs_validates_image_paths() {
    let dir = std::env::temp_dir().join(format!("ava_orch_inject_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let img = dir.join("pic.png");
    std::fs::write(&img, b"png").unwrap();

    let mut graph = skeleton_graph(None);
    graph
        .nodes
        .push(input_node("img_1", "图片", NodeType::Image, None));
    let schema = extract_input_schema(&graph);

    // 合法路径注入成功。
    let path = img.to_string_lossy().to_string();
    let ok = inject_auto_inputs(&graph, &schema, &json!({ "图片": path })).unwrap();
    let node = ok.nodes.iter().find(|n| n.id == "img_1").unwrap();
    assert_eq!(node.config.as_ref().unwrap()["file_path"], json!(path));

    // 路径不存在 / MIME 白名单外 / 数组含非字符串 → fail fast。
    let missing = inject_auto_inputs(
        &graph,
        &schema,
        &json!({ "图片": dir.join("no.png").to_string_lossy().to_string() }),
    )
    .unwrap_err();
    assert!(missing.contains("不存在"), "unexpected error: {missing}");
    // MIME 白名单校验要求文件真实存在（先做存在性检查）。
    let txt = dir.join("pic.txt");
    std::fs::write(&txt, b"t").unwrap();
    let bad_ext = inject_auto_inputs(
        &graph,
        &schema,
        &json!({ "图片": txt.to_string_lossy().to_string() }),
    )
    .unwrap_err();
    assert!(
        bad_ext.contains("不是支持的图像类型"),
        "unexpected error: {bad_ext}"
    );
    let bad_arr = inject_auto_inputs(&graph, &schema, &json!({ "图片": [1] })).unwrap_err();
    assert!(bad_arr.contains("类型不符"), "unexpected error: {bad_arr}");

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[serial]
fn validate_graph_rejects_dangling_edge() {
    let mut graph = skeleton_graph(None);
    graph.edges[0].target = "ghost".to_string();
    let err = validate_graph(&graph).unwrap_err();
    assert!(err.contains("ghost"), "unexpected error: {err}");
}

#[test]
#[serial]
fn validate_graph_rejects_duplicate_node_id() {
    let mut graph = skeleton_graph(None);
    graph.nodes.push(start_node(None));
    let err = validate_graph(&graph).unwrap_err();
    assert!(err.contains("start"), "unexpected error: {err}");
}

#[test]
#[serial]
fn validate_graph_accepts_end_outputs() {
    let mut graph = skeleton_graph(None);
    graph.nodes[1].config = Some(json!({
        "outputs": [{ "name": "answer", "value_selector": ["start", "content"] }]
    }));
    assert!(validate_graph(&graph).is_ok());
}

#[test]
#[serial]
fn validate_graph_rejects_bad_end_outputs() {
    // 输出变量名重复。
    let mut graph = skeleton_graph(None);
    graph.nodes[1].config = Some(json!({ "outputs": [
        { "name": "a", "value_selector": ["start", "content"] },
        { "name": "a", "value_selector": ["start", "content"] }
    ] }));
    let err = validate_graph(&graph).unwrap_err();
    assert!(err.contains("重复"), "unexpected error: {err}");
    // 变量名非法。
    let mut graph = skeleton_graph(None);
    graph.nodes[1].config = Some(json!({ "outputs": [
        { "name": "9bad", "value_selector": ["start", "content"] }
    ] }));
    let err = validate_graph(&graph).unwrap_err();
    assert!(err.contains("非法"), "unexpected error: {err}");
    // value_selector 缺失。
    let mut graph = skeleton_graph(None);
    graph.nodes[1].config = Some(json!({ "outputs": [
        { "name": "ok_name", "value_selector": [] }
    ] }));
    let err = validate_graph(&graph).unwrap_err();
    assert!(err.contains("value_selector"), "unexpected error: {err}");
}

#[test]
#[serial]
fn validate_graph_rejects_reserved_namespace_ids() {
    // env/conversation 为变量池虚拟节点保留 id。
    for reserved in ["env", "conversation"] {
        let mut graph = skeleton_graph(None);
        graph.nodes[0].id = reserved.into();
        let err = validate_graph(&graph).unwrap_err();
        assert!(err.contains("保留字"), "unexpected error: {err}");
    }
}

#[test]
#[serial]
fn validate_graph_rejects_multiple_start_nodes() {
    // 两个不同 id 的 Start：对齐 Dify「已有 Start 即不可再添加」，
    // 后端兜底拒绝（多 Start 会作为多根被静默并行执行）。
    let mut graph = skeleton_graph(None);
    let mut second = start_node(None);
    second.id = "start_2".to_string();
    graph.nodes.push(second);
    let err = validate_graph(&graph).unwrap_err();
    assert!(
        err.contains("最多允许一个 Start"),
        "unexpected error: {err}"
    );
}

#[test]
#[serial]
fn validate_graph_allows_missing_start_until_publish() {
    // 搭建期允许暂无 Start（存在性由 publish 前置校验负责，对齐 Dify
    // checklist 的发布时机）。
    let mut graph = skeleton_graph(None);
    graph.nodes.remove(0);
    graph.edges.clear();
    assert!(validate_graph(&graph).is_ok());
}

#[test]
#[serial]
fn validate_graph_rejects_duplicate_end_output_across_nodes() {
    // 跨 End 重名输出（对齐 Dify duplicateOutputVariable）。
    let mut graph = skeleton_graph(None);
    graph.nodes[1].config = Some(json!({ "outputs": [
        { "name": "answer", "value_selector": ["start", "content"] }
    ] }));
    let mut end2 = end_node();
    end2.id = "end_2".to_string();
    end2.config = Some(json!({ "outputs": [
        { "name": "answer", "value_selector": ["start", "content"] }
    ] }));
    graph.nodes.push(end2);
    let err = validate_graph(&graph).unwrap_err();
    assert!(err.contains("多个 End 节点重复"), "unexpected error: {err}");
    assert!(err.contains("end_2"), "unexpected error: {err}");
}

#[test]
#[serial]
fn validate_graph_allows_distinct_end_outputs_across_nodes() {
    // 多 End 各自不同名输出：合法（多分支各自收尾是常规用法，对齐 Dify）。
    let mut graph = skeleton_graph(None);
    graph.nodes[1].config = Some(json!({ "outputs": [
        { "name": "answer_a", "value_selector": ["start", "content"] }
    ] }));
    let mut end2 = end_node();
    end2.id = "end_2".to_string();
    end2.config = Some(json!({ "outputs": [
        { "name": "answer_b", "value_selector": ["start", "content"] }
    ] }));
    graph.nodes.push(end2);
    assert!(validate_graph(&graph).is_ok());
}

#[test]
#[serial]
fn validate_env_vars_rules() {
    // 名称合法 + 唯一 → 通过。
    let mut graph = skeleton_graph(None);
    graph.environment_variables = vec![
        crate::orchestration::model::EnvVar {
            name: "api_base".into(),
            value: json!("http://x"),
        },
        crate::orchestration::model::EnvVar {
            name: "retry_2".into(),
            value: json!(2),
        },
    ];
    assert!(validate_graph(&graph).is_ok());
    // 名称非法。
    let mut graph = skeleton_graph(None);
    graph.environment_variables = vec![crate::orchestration::model::EnvVar {
        name: "9bad".into(),
        value: json!(1),
    }];
    assert!(validate_graph(&graph).unwrap_err().contains("非法"));
    // 名称重复。
    let mut graph = skeleton_graph(None);
    graph.environment_variables = vec![
        crate::orchestration::model::EnvVar {
            name: "dup".into(),
            value: json!(1),
        },
        crate::orchestration::model::EnvVar {
            name: "dup".into(),
            value: json!(2),
        },
    ];
    assert!(validate_graph(&graph).unwrap_err().contains("重复"));
}

#[test]
#[serial]
fn validate_graph_rejects_bad_assign_write_to() {
    let mut graph = skeleton_graph(None);
    graph.nodes.push(crate::orchestration::model::Node {
        id: "assign_1".into(),
        node_type: NodeType::Assign,
        label: "赋值".into(),
        config: Some(json!({ "value": "x", "write_to": "9bad" })),
        position: crate::orchestration::model::Position { x: 0.0, y: 0.0 },
        metadata: None,
        parent_id: None,
    });
    let err = validate_graph(&graph).unwrap_err();
    assert!(err.contains("写回变量名"), "unexpected error: {err}");
}

#[test]
#[serial]
fn validate_graph_accepts_iteration_subgraph() {
    // 合法迭代子图：容器 + iteration_start + llm 子节点（边不跨边界）。
    assert!(validate_graph(&iteration_graph()).is_ok());
}

#[test]
#[serial]
fn validate_graph_rejects_orphan_iteration_start() {
    // iteration_start 悬空在容器外。
    let mut graph = iteration_graph();
    graph.nodes[2].parent_id = None;
    let err = validate_graph(&graph).unwrap_err();
    assert!(
        err.contains("必须位于迭代容器内"),
        "unexpected error: {err}"
    );
}

#[test]
#[serial]
fn validate_graph_rejects_dangling_parent_id() {
    let mut graph = iteration_graph();
    graph.nodes[2].parent_id = Some("ghost".into());
    let err = validate_graph(&graph).unwrap_err();
    assert!(err.contains("不存在"), "unexpected error: {err}");
    // parent_id 指向非容器节点。
    let mut graph = iteration_graph();
    graph.nodes[2].parent_id = Some("start".into());
    let err = validate_graph(&graph).unwrap_err();
    assert!(err.contains("不是迭代容器"), "unexpected error: {err}");
}

#[test]
#[serial]
fn validate_graph_rejects_nested_iteration() {
    // 容器内不允许嵌套迭代容器。
    let mut graph = iteration_graph();
    graph
        .nodes
        .push(node_of("iter_2", NodeType::Iteration, Some("iter_1")));
    let err = validate_graph(&graph).unwrap_err();
    assert!(err.contains("不可放入迭代容器"), "unexpected error: {err}");
}

#[test]
#[serial]
fn validate_graph_rejects_start_end_in_container() {
    // 容器内禁止 start / end（将既有画布节点移入容器触发；不新增节点，
    // 否则会先触发 Start 唯一性校验而掩盖容器错误）。
    let mut graph = iteration_graph();
    graph.nodes[0].parent_id = Some("iter_1".into());
    let err = validate_graph(&graph).unwrap_err();
    assert!(err.contains("不可放入迭代容器"), "unexpected error: {err}");
    let mut graph = iteration_graph();
    graph.nodes[4].parent_id = Some("iter_1".into());
    let err = validate_graph(&graph).unwrap_err();
    assert!(err.contains("不可放入迭代容器"), "unexpected error: {err}");
}

#[test]
#[serial]
fn validate_graph_requires_iteration_start_child() {
    // 容器缺少迭代开始子节点。
    let mut graph = iteration_graph();
    graph.nodes.remove(2);
    graph.edges.retain(|e| e.source != "iter_start");
    let err = validate_graph(&graph).unwrap_err();
    assert!(err.contains("迭代开始子节点"), "unexpected error: {err}");
    // 双迭代开始子节点同样拒绝。
    let mut graph = iteration_graph();
    graph.nodes.push(node_of(
        "iter_start2",
        NodeType::IterationStart,
        Some("iter_1"),
    ));
    let err = validate_graph(&graph).unwrap_err();
    assert!(err.contains("迭代开始子节点"), "unexpected error: {err}");
}

#[test]
#[serial]
fn validate_graph_rejects_cross_container_edges() {
    // 容器外节点直连容器内子节点（跨边界）。
    let mut graph = iteration_graph();
    graph.edges.push(Edge {
        id: "e4".to_string(),
        source: "start".to_string(),
        target: "llm_1".to_string(),
        label: None,
        source_port: None,
        target_port: None,
        is_back_edge: None,
    });
    let err = validate_graph(&graph).unwrap_err();
    assert!(err.contains("跨越迭代容器边界"), "unexpected error: {err}");
    // 容器内子节点直连容器外节点（跨边界）。
    let mut graph = iteration_graph();
    graph.edges.push(Edge {
        id: "e5".to_string(),
        source: "llm_1".to_string(),
        target: "end".to_string(),
        label: None,
        source_port: None,
        target_port: None,
        is_back_edge: None,
    });
    let err = validate_graph(&graph).unwrap_err();
    assert!(err.contains("跨越迭代容器边界"), "unexpected error: {err}");
}

#[test]
#[serial]
fn validate_graph_rejects_edges_between_different_containers() {
    // 两个容器的子节点互连。
    let mut graph = iteration_graph();
    graph
        .nodes
        .push(node_of("iter_2", NodeType::Iteration, None));
    graph.nodes.push(node_of(
        "iter_start2",
        NodeType::IterationStart,
        Some("iter_2"),
    ));
    graph
        .nodes
        .push(node_of("llm_2", NodeType::Llm, Some("iter_2")));
    graph.edges.push(Edge {
        id: "e6".to_string(),
        source: "llm_1".to_string(),
        target: "llm_2".to_string(),
        label: None,
        source_port: None,
        target_port: None,
        is_back_edge: None,
    });
    let err = validate_graph(&graph).unwrap_err();
    assert!(err.contains("不同迭代容器"), "unexpected error: {err}");
}
