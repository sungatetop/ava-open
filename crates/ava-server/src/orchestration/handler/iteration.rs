//! 迭代容器子图执行器（对齐 Dify IterationNode / iteration-start）。
//!
//! 容器节点被调度时，按 `iterator_path` 从主变量池取数组逐项执行容器内子图：
//! - **轮次隔离**：每轮以独立轮池（`node_id → 输出`）驱动子节点输入汇聚，
//!   子节点只读轮池不读主池（数据只经容器进出，对齐 `validate_containers`）；
//! - **调度复用**：子图调度复用 [`build_schedule`] / [`activation_targets`]
//!   （入度归零入队 + back 边重入 + wait_any 吸收），节点执行复用
//!   [`GraphExecutor::execute_node_uncached`]（状态/journal/用量/流式事件全量
//!   复用，增量缓存逐轮旁路——每轮必须真实重跑）；
//! - **输出收集**：每轮输出经 `output_selector` 从轮池解析（点号路径，缺省
//!   Null），按轮序聚合为数组（`flatten_output` 时拍平一层）；
//! - **容错**：`error_handle_mode` 控制失败轮处理（terminated 整节点失败 /
//!   continue-on-error 占位 Null / remove-abnormal-output 剔除）。
//!
//! 约束：容器内不支持 human_input（HITL 暂停语义与逐轮作用域冲突，直接报错）。

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use chrono::Utc;
use futures_util::future::join_all;
use serde_json::{json, Value};
use tokio::sync::Semaphore;
use tracing::info;

use super::human_input::AWAITING_INPUT_KEY;
use super::{NodeContext, NodeHandler};
use crate::orchestration::executor::{activation_targets, build_schedule, GraphExecutor};
use crate::orchestration::model::{
    Edge, IterationErrorMode, IterationNodeConfig, NodeStatus, NodeType, OrchestrationGraph,
    RunJournalEvent, UsageStats,
};

/// 并行轮次上限（对齐 Dify parallel_nums 硬上限，配置侧同样钳制）。
const MAX_PARALLEL_NUMS: u32 = 100;

/// 迭代容器处理器：输入参数（上游汇聚数据）被忽略——迭代输入一律经
/// `iterator_path` 从主变量池解析（对齐 Dify iterator_selector）。
pub(crate) struct IterationHandler;

impl NodeHandler for IterationHandler {
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        _input: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(run_iteration(ctx))
    }
}

async fn run_iteration(ctx: NodeContext<'_>) -> Result<Value, String> {
    let executor = ctx.executor;
    let container_id = ctx.node_id;
    info!(container = %container_id, "Iteration node started");

    // 1. 配置。
    let config: IterationNodeConfig = match ctx.config().await? {
        Some(v) => {
            serde_json::from_value(v).map_err(|e| format!("Invalid iteration node config: {e}"))?
        }
        None => IterationNodeConfig::default(),
    };

    // 2. 子图视图（容器子节点 + 容器内边）。
    let graph = {
        let session = executor.session.lock().await;
        executor.exec_graph(&session).clone()
    };
    let sub = subgraph_of(&graph, container_id);
    let start_id = sub
        .nodes
        .iter()
        .find(|n| n.node_type == NodeType::IterationStart)
        .map(|n| n.id.clone())
        .ok_or_else(|| format!("迭代容器 {container_id} 缺少迭代开始子节点"))?;

    // 3. 迭代输入：主变量池点号路径解析 → 数组（缺省/非数组按节点失败处理）。
    let items: Vec<Value> = match config.iterator_path.as_deref() {
        Some(path) => {
            let pool = executor.pool_snapshot().await;
            match resolve_path(&pool, path) {
                Some(Value::Array(arr)) => arr.clone(),
                Some(other) => {
                    return Err(format!(
                        "迭代输入 {path} 非数组（实际为 {}）",
                        json_type_name(other)
                    ))
                }
                None => return Err(format!("迭代输入 {path} 在变量池中不存在")),
            }
        }
        None => return Err("迭代容器未配置迭代输入（iterator_path）".to_string()),
    };
    let total = items.len() as u32;

    // 4. 子图调度表（入度状态按轮克隆重放）。
    let (outgoing, pending_inputs, wait_any) = build_schedule(&sub);

    // 5. 逐轮执行（保持轮序聚合；并行按 parallel_nums 限流）。
    let round_fut = |(round, item): (usize, Value)| {
        run_round(
            executor,
            container_id,
            round,
            item,
            &start_id,
            &sub,
            &outgoing,
            &pending_inputs,
            &wait_any,
            &config,
            total,
        )
    };
    let results: Vec<Result<Value, String>> = if config.is_parallel {
        let sem = Arc::new(Semaphore::new(
            config.parallel_nums.clamp(1, MAX_PARALLEL_NUMS) as usize,
        ));
        let rounds = items.into_iter().enumerate().map(|(round, item)| {
            let sem = sem.clone();
            async move {
                let _permit = sem
                    .acquire_owned()
                    .await
                    .map_err(|e| format!("并行信号量获取失败: {e}"))?;
                round_fut((round, item)).await
            }
        });
        join_all(rounds).await
    } else {
        let mut results = Vec::with_capacity(items.len());
        for indexed in items.into_iter().enumerate() {
            if executor.cancelled.load(Ordering::Relaxed) {
                return Err("Execution cancelled".to_string());
            }
            results.push(round_fut(indexed).await);
        }
        results
    };

    // 6. 聚合 + 轮次容错（保轮序；failed 轮按模式占位/剔除）。
    let mut slots: Vec<Option<Value>> = Vec::with_capacity(results.len());
    let mut first_error: Option<(usize, String)> = None;
    for (round, result) in results.into_iter().enumerate() {
        match result {
            Ok(v) => slots.push(Some(v)),
            Err(e) => {
                if first_error.is_none() {
                    first_error = Some((round, e));
                }
                slots.push(None);
            }
        }
    }
    if let Some((round, e)) = &first_error {
        if config.error_handle_mode == IterationErrorMode::Terminated {
            return Err(format!("迭代第 {} 轮失败: {e}", round + 1));
        }
    }
    let collected: Vec<Value> = slots
        .into_iter()
        .enumerate()
        .filter_map(|(round, slot)| match slot {
            Some(v) => Some(v),
            None => match config.error_handle_mode {
                IterationErrorMode::ContinueOnError => {
                    info!(container = %container_id, round, "Iteration round failed, placeholder Null");
                    Some(Value::Null)
                }
                // remove-abnormal-output 剔除失败轮（terminated 已提前返回）。
                _ => None,
            },
        })
        .collect();
    if let Some((round, e)) = &first_error {
        warn_round_failure(container_id, *round, total, e);
    }

    // 7. flatten（数组轮输出拍平一层）+ 清子节点增量缓存（下次 run 必须重跑）。
    let output = if config.flatten_output {
        let mut flat: Vec<Value> = Vec::new();
        for v in collected {
            match v {
                Value::Array(arr) => flat.extend(arr),
                other => flat.push(other),
            }
        }
        Value::Array(flat)
    } else {
        Value::Array(collected)
    };
    {
        let mut run_state = executor.run_state.lock().await;
        for child in &sub.nodes {
            run_state.cache_versions.remove(&child.id);
        }
    }
    info!(container = %container_id, "Iteration node completed");
    Ok(json!({ "output": output }))
}

/// 记录容错后的失败轮（terminated 已整节点失败，无需此处记）。
fn warn_round_failure(container_id: &str, round: usize, total: u32, error: &str) {
    tracing::warn!(
        container = %container_id,
        round,
        total,
        error = %error,
        "Iteration round failure absorbed by error_handle_mode"
    );
}

/// 执行单轮：重置子节点运行态 → 注入迭代开始输出 → 子图波次调度 → 轮输出解析。
#[allow(clippy::too_many_arguments)]
async fn run_round(
    executor: &GraphExecutor,
    container_id: &str,
    round: usize,
    item: Value,
    start_id: &str,
    sub: &OrchestrationGraph,
    outgoing: &HashMap<String, Vec<Edge>>,
    base_pending: &HashMap<String, usize>,
    wait_any: &HashSet<String>,
    config: &IterationNodeConfig,
    total: u32,
) -> Result<Value, String> {
    let result = run_round_inner(
        executor,
        container_id,
        round,
        item,
        start_id,
        sub,
        outgoing,
        base_pending,
        wait_any,
        config,
    )
    .await;
    let status = if result.is_ok() {
        "completed"
    } else {
        "failed"
    };
    executor.append_journal(RunJournalEvent::IterationRound {
        node_id: container_id.to_string(),
        ts: Utc::now().to_rfc3339(),
        round: round as u32,
        total,
        status: status.to_string(),
    });
    // 每轮结束推送 run_state 全量快照：容器 #N 进度（iterations）与子节点
    // 逐轮输出（iteration_start 的 item/index）随快照实时同步到前端。
    executor.notify_run_state().await;
    result
}

/// 单轮主体（journal 由 [`run_round`] 包裹记录）。
#[allow(clippy::too_many_arguments)]
async fn run_round_inner(
    executor: &GraphExecutor,
    container_id: &str,
    round: usize,
    item: Value,
    start_id: &str,
    sub: &OrchestrationGraph,
    outgoing: &HashMap<String, Vec<Edge>>,
    base_pending: &HashMap<String, usize>,
    wait_any: &HashSet<String>,
    config: &IterationNodeConfig,
) -> Result<Value, String> {
    let mut pending_inputs = base_pending.clone();
    let start_output = json!({ "item": item, "index": round });
    // 轮池：迭代开始输出 + 本轮已完成子节点输出（变量解析与输入汇聚的唯一
    // 本轮数据源；经 round_scope 叠加于主池之上，实现逐轮隔离）。
    let mut round_pool: HashMap<String, Value> = HashMap::new();
    round_pool.insert(start_id.to_string(), start_output.clone());

    // 每轮重置子节点运行态（状态/错误/缓存——增量缓存逐轮必须旁路）+ 注入
    // 迭代开始输出 + 容器进度（前端容器头部 #N）。
    {
        let mut run_state = executor.run_state.lock().await;
        for child in &sub.nodes {
            run_state
                .node_status
                .insert(child.id.clone(), NodeStatus::Pending);
            run_state.node_errors.remove(&child.id);
            run_state.cache_versions.remove(&child.id);
        }
        run_state
            .node_outputs
            .insert(start_id.to_string(), start_output.clone());
        run_state
            .node_status
            .insert(start_id.to_string(), NodeStatus::Completed);
        run_state
            .iterations
            .insert(container_id.to_string(), (round + 1) as i32);
    }
    executor.emit_node_result(start_id, &start_output);

    // 子图波次调度：入度归零入队；迭代开始节点输出已注入，激活其出边后跳过
    // （不独立执行，对齐 Dify iteration-start）。
    let mut ready: VecDeque<String> = sub
        .nodes
        .iter()
        .filter(|n| {
            n.node_type != NodeType::IterationStart
                && pending_inputs.get(n.id.as_str()).copied().unwrap_or(0) == 0
        })
        .map(|n| n.id.clone())
        .collect();
    {
        let start_edges = outgoing.get(start_id).map(Vec::as_slice).unwrap_or(&[]);
        let targets =
            activation_targets(start_edges, &HashSet::new(), &mut pending_inputs, wait_any);
        for (target, _) in targets {
            ready.push_back(target);
        }
    }

    while !ready.is_empty() {
        if executor.cancelled.load(Ordering::Relaxed) {
            return Err("Execution cancelled".to_string());
        }
        // 波内并发：输入汇聚后并发执行（execute_node 内部 wave 信号量限流）。
        // 轮池快照随节点注入（round_scope）：变量解析逐轮隔离，并行轮次互不串扰。
        let futs = ready.drain(..).map(|id| {
            let input = gather_round_inputs(sub, &id, &round_pool);
            let scope = round_pool.clone();
            async move { executor.execute_node_uncached(id, input, Some(scope)).await }
        });
        for (node_id, result) in join_all(futs).await {
            match result {
                Ok(output) => {
                    // HITL 不支持在迭代子图内（暂停语义与逐轮作用域冲突）。
                    if output.get(AWAITING_INPUT_KEY).is_some() {
                        return Err(format!("迭代容器内不支持 human_input 节点（{node_id}）"));
                    }
                    // 子节点用量累计到会话级（主循环只统计容器自身输出）。
                    let usage_value = output.get("usage").unwrap_or(&output);
                    if let Some(usage) = UsageStats::from_value(usage_value) {
                        let mut session = executor.session.lock().await;
                        session.total_usage.add(&usage);
                    }
                    round_pool.insert(node_id.clone(), output.clone());
                    let matched_ports: HashSet<String> = output
                        .get("__matched_port")
                        .and_then(Value::as_str)
                        .map(|s| s.split(',').map(|p| p.trim().to_string()).collect())
                        .unwrap_or_default();
                    let edges = outgoing.get(&node_id).map(Vec::as_slice).unwrap_or(&[]);
                    for (target, _) in
                        activation_targets(edges, &matched_ports, &mut pending_inputs, wait_any)
                    {
                        ready.push_back(target);
                    }
                }
                Err(e) => {
                    mark_round_node_failed(executor, &node_id, &e).await;
                    return Err(format!("子节点 {node_id} 失败: {e}"));
                }
            }
        }
    }

    // 每轮输出：output_selector 从轮池解析（缺省/路径缺失取 Null 占位）。
    Ok(match config.output_selector.as_deref() {
        Some(path) => resolve_path(&round_pool, path)
            .cloned()
            .unwrap_or(Value::Null),
        None => Value::Null,
    })
}

/// 轮内节点失败兜底：execute_node 失败路径不落状态，由这里标记并广播。
async fn mark_round_node_failed(executor: &GraphExecutor, node_id: &str, error: &str) {
    {
        let mut run_state = executor.run_state.lock().await;
        run_state
            .node_status
            .insert(node_id.to_string(), NodeStatus::Failed);
        run_state
            .node_errors
            .insert(node_id.to_string(), error.to_string());
        run_state.cache_versions.remove(node_id);
    }
    executor.append_journal(RunJournalEvent::NodeFailed {
        node_id: node_id.to_string(),
        ts: Utc::now().to_rfc3339(),
        error: error.to_string(),
    });
    executor.emit_node_status(node_id, NodeStatus::Failed, Some(error.to_string()));
}

/// 容器子图视图：`parent_id` 归属的子节点 + 两端均在容器内的边。
fn subgraph_of(graph: &OrchestrationGraph, container_id: &str) -> OrchestrationGraph {
    let in_container = |node_id: &str| {
        graph
            .nodes
            .iter()
            .any(|n| n.id == node_id && n.parent_id.as_deref() == Some(container_id))
    };
    OrchestrationGraph {
        version: graph.version,
        nodes: graph
            .nodes
            .iter()
            .filter(|n| n.parent_id.as_deref() == Some(container_id))
            .cloned()
            .collect(),
        edges: graph
            .edges
            .iter()
            .filter(|e| in_container(&e.source) && in_container(&e.target))
            .cloned()
            .collect(),
        ..Default::default()
    }
}

/// 轮池输入汇聚（镜像主循环 `gather_inputs`，仅读轮池：子图与主图数据隔离）。
fn gather_round_inputs(
    sub: &OrchestrationGraph,
    node_id: &str,
    pool: &HashMap<String, Value>,
) -> Value {
    let mut inputs = serde_json::Map::new();
    let mut node_meta = serde_json::Map::new();
    for edge in sub.edges.iter().filter(|e| e.target == node_id) {
        let Some(output) = pool.get(&edge.source) else {
            continue;
        };
        let key = edge
            .target_port
            .clone()
            .unwrap_or_else(|| edge.source.clone());
        inputs.insert(key, output.clone());
        if let Some(src) = sub.nodes.iter().find(|n| n.id == edge.source) {
            node_meta.insert(
                src.id.clone(),
                json!({ "label": src.label, "node_type": src.node_type }),
            );
        }
    }
    json!({
        "inputs": Value::Object(inputs),
        "__meta": { "nodes": Value::Object(node_meta) },
    })
}

/// 点号路径解析：`node.var.attr` → 池取值（兼容 `{{#node.var#}}` 模板包裹）。
fn resolve_path<'a>(pool: &'a HashMap<String, Value>, path: &str) -> Option<&'a Value> {
    let path = path
        .trim()
        .trim_start_matches("{{#")
        .trim_end_matches("#}}")
        .trim();
    let mut parts = path.split('.');
    let node_id = parts.next()?;
    let mut current = pool.get(node_id)?;
    for seg in parts {
        current = current.get(seg)?;
    }
    Some(current)
}

fn json_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
#[path = "iteration_tests.rs"]
mod tests;
