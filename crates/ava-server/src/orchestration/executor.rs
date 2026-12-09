//! 图执行器：队列式 DAG 执行。
//!
//! 核心语义：
//! - **三态分离**：会话持有**定义态**（图结构），执行态写入独立
//!   [`RunState`]（节点状态/输出/缓存/用量）并落盘
//!   `runs/<runId>/{graph.json,journal.jsonl,state.json}`（Phase 1）。
//! - **入度等待**：执行前预计算各节点入度（非 back 边、按来源去重）；节点完成后
//!   递减激活出边目标的入度，**归零才入队**——汇聚节点（Join）拿到全部上游输出
//!   后只执行一次；back 边（Loop 打回）绕过入度直接重入。
//! - **wave 并行**：ready_queue 中彼此独立的节点经 `join_all` 并发执行（I/O-bound
//!   的 LLM 调用获得真并行加速），wave 内经信号量限流；session 锁仅在状态读写下
//!   短暂持有。
//! - **增量执行**：已完成节点（Completed + cache_version + output，播种自上一
//!   run 的 state.json）直接复用结果，跳过重跑（崩溃恢复 / run-to-here 均受益）。
//! - **错误路由**：`source_port == "__on_error__"` 出边为错误分支，节点失败时
//!   注入错误上下文继续执行；无 on_error 边则整图失败。
//! - **增量事件**：节点状态/输出变化经 broadcast 推送 `NodeStatus`/`NodeResult`
//!   增量事件（run 起止推送 `RunState` 全量），journal 记录节点生命周期；
//!   Agent 节点的流式文本/工具调用经 `NodeDelta`/`NodeToolCall` 实时推送并落盘。
//!
//! 锁序约定：如需同时持有 `session` 与 `run_state` 锁，**必须先 session 后
//! run_state**，避免死锁。

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use chrono::Utc;
use futures_util::future::join_all;
use serde_json::Value;
use tokio::sync::{broadcast, Mutex, Semaphore};
use tracing::{debug, error, info, warn};

use super::cycle;
use super::handler;
use super::model::{
    Edge, ErrorPolicy, ErrorStrategy, GraphPhase, GraphProgress, JoinNodeConfig, JoinStrategy,
    NodeStatus, NodeType, OrchestrationEvent, OrchestrationGraph, OrchestrationSession,
    RunJournalEvent, RunState, SessionStatus, UsageStats, CONVERSATION_NODE_ID, ENV_NODE_ID,
};
use super::service::OrchestrationService;
use super::storage::OrchestrationStore;

/// 错误出边保留端口名：`Edge.source_port == Some(ON_ERROR_PORT)` 表示错误处理分支。
pub const ON_ERROR_PORT: &str = "__on_error__";

/// fail-branch 错误策略出边端口名（对齐 Dify `fail-branch` sourceHandle）。
pub const FAIL_BRANCH_PORT: &str = "fail-branch";

/// wave 内节点并发上限（LLM 调用 I/O-bound，防止宽图瞬时打满供应商限流）。
const MAX_WAVE_CONCURRENCY: usize = 4;

/// 单节点执行结果。
type NodeResult = Result<Value, String>;

/// 图执行器：驱动一张编排图跑完 / 跑到目标节点。
pub struct GraphExecutor {
    /// 会话（**定义态**：图结构 + 会话级状态），执行期间仅更新会话级状态。
    pub(crate) session: Arc<Mutex<OrchestrationSession>>,
    /// 运行态（节点状态/输出/缓存/用量/耗时），仅存内存 + 运行落盘。
    pub(crate) run_state: Arc<Mutex<RunState>>,
    /// 持久化（定义态原子 JSON 写 + 运行三件套）。
    pub(crate) store: OrchestrationStore,
    /// 执行环境：LLM 调用（Agent/语义路由/Loop 判定）经 OrchestrationService 注入。
    pub(crate) env: Arc<OrchestrationService>,
    /// 事件广播（WS 推送：session/run_state 全量 + node 增量 + graph 进度）。
    pub(crate) events: broadcast::Sender<OrchestrationEvent>,
    /// 取消标记（stop 端点置位，wave 间与节点执行前检查）。
    pub(crate) cancelled: Arc<AtomicBool>,
    /// 策略恢复标记：本次 run 中有节点经 fail-branch/default-value 错误策略
    /// 恢复（终态记 `partial_succeeded`，对齐 Dify）。
    handled_failures: Arc<AtomicBool>,
    /// 试运行模式（单节点调试）：不落 run 历史/会话状态、不广播 WS 事件。
    dry_run: bool,
    /// 协作式取消令牌：传播到引擎回合（LLM/工具调用中即断，无需等节点完成）。
    cancellation: tokio_util::sync::CancellationToken,
    /// 会话 id（journal/run 落盘定位，构造时缓存避免反复锁 session）。
    session_id: String,
    /// 本次执行的 run id（节点会话缓存按 run 隔离）。
    run_id: String,
    /// wave 内并发限流。
    concurrency: Arc<Semaphore>,
    /// 运行入参快照（Start 节点变量注入源，`{ "<var>": value }`；对齐 Dify
    /// run inputs）。构造时注入，Start handler 只读消费。
    start_inputs: Value,
    /// 执行图覆盖（invoke 用发布快照）：Some 时执行/调度/落盘均以快照为准，
    /// session.graph（draft）保持不动；draft run 时为 None。
    graph_override: Option<Arc<OrchestrationGraph>>,
}

impl GraphExecutor {
    pub fn new(
        session: OrchestrationSession,
        store: OrchestrationStore,
        env: Arc<OrchestrationService>,
        events: broadcast::Sender<OrchestrationEvent>,
    ) -> Self {
        Self {
            session_id: session.id.clone(),
            session: Arc::new(Mutex::new(session)),
            run_state: Arc::new(Mutex::new(RunState::default())),
            store,
            env,
            events,
            cancelled: Arc::new(AtomicBool::new(false)),
            handled_failures: Arc::new(AtomicBool::new(false)),
            dry_run: false,
            cancellation: tokio_util::sync::CancellationToken::new(),
            run_id: uuid::Uuid::new_v4().to_string(),
            concurrency: Arc::new(Semaphore::new(MAX_WAVE_CONCURRENCY)),
            start_inputs: Value::Null,
            graph_override: None,
        }
    }

    /// 注入运行入参（Start 节点变量源，`{ "<var>": value }`）。
    pub(crate) fn with_start_inputs(mut self, inputs: Value) -> Self {
        self.start_inputs = inputs;
        self
    }

    /// 注入执行图覆盖（invoke 发布快照）：执行/调度/run 目录 graph.json 均以
    /// 快照为准；会话内 draft graph 不被读写（persist 仅更新状态字段）。
    pub(crate) fn with_graph_override(mut self, graph: OrchestrationGraph) -> Self {
        self.graph_override = Some(Arc::new(graph));
        self
    }

    /// 实际执行图：override（invoke 快照）优先，否则 session.graph（draft）。
    ///
    /// 调用方须已持有 session 锁（借用其字段，避免重复加锁）。
    pub(crate) fn exec_graph<'a>(
        &'a self,
        session: &'a OrchestrationSession,
    ) -> &'a OrchestrationGraph {
        self.graph_override.as_deref().unwrap_or(&session.graph)
    }

    /// 运行入参快照（Start handler 只读消费；不锁，构造时定型）。
    pub(crate) fn start_inputs(&self) -> &Value {
        &self.start_inputs
    }

    /// 本次执行的 run id。
    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    /// 引擎级取消令牌（节点 LLM 调用传播用）。
    pub(crate) fn cancellation(&self) -> &tokio_util::sync::CancellationToken {
        &self.cancellation
    }

    /// 启用试运行模式（单节点调试）：不落 run 历史/会话状态、不广播 WS。
    pub(crate) fn with_dry_run(mut self) -> Self {
        self.dry_run = true;
        self
    }

    /// 请求取消执行：wave 间/节点执行前检查 + 引擎回合内协作中断。
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.cancellation.cancel();
    }

    /// 追加 journal 事件（节点生命周期/工具调用等，落盘 journal.jsonl）。
    pub(crate) fn append_journal(&self, event: RunJournalEvent) {
        if self.dry_run {
            return;
        }
        if let Err(e) = self
            .store
            .append_journal(&self.session_id, &self.run_id, &event)
        {
            warn!(error = %e, "写入运行 journal 失败");
        }
    }

    /// 节点当前迭代计数（Loop handler 判定 max_retries 用）。
    pub(crate) async fn node_iteration(&self, node_id: &str) -> i32 {
        let run_state = self.run_state.lock().await;
        run_state.iterations.get(node_id).copied().unwrap_or(0)
    }

    /// 变量池快照：`node_id → 节点完整输出`（对齐 Dify VariablePool 的
    /// `(node_id, var) → value` 语义，直接以 `RunState.node_outputs` 为权威，
    /// 派生浅拷贝供模板渲染锁外使用）。
    pub(crate) async fn pool_snapshot(&self) -> HashMap<String, Value> {
        self.run_state.lock().await.node_outputs.clone()
    }

    /// 写回会话变量（assign 节点）：写入变量池 conversation 命名空间虚拟节点，
    /// run 收尾由 [`Self::finalize_run`] 同步到会话 JSON（跨 run 存续）。
    pub(crate) async fn write_conversation_var(&self, name: String, value: Value) {
        let mut run_state = self.run_state.lock().await;
        let entry = run_state
            .node_outputs
            .entry(CONVERSATION_NODE_ID.to_string())
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if let Value::Object(map) = entry {
            map.insert(name, value);
        }
    }

    /// 根节点播种：入度为 0 的顶层节点进入主循环 ready 队列（对齐 Dify「无前驱
    /// 节点即根」语义——Start 节点 + 无入边的独立源节点）。迭代容器子节点由容器
    /// 逐轮调度执行（run_round 注入迭代开始输出），不在此播种。
    fn seed_roots<'a>(
        graph: &'a OrchestrationGraph,
        pending_inputs: &'a HashMap<String, usize>,
    ) -> impl Iterator<Item = String> + 'a {
        graph
            .nodes
            .iter()
            .filter(move |n| {
                n.parent_id.is_none() && pending_inputs.get(&n.id).copied().unwrap_or(0) == 0
            })
            .map(|n| n.id.clone())
    }

    /// 跑完整张图。
    pub async fn run(&self) -> Result<(), String> {
        self.run_to_node(None, false).await
    }

    /// 执行图到指定节点。
    ///
    /// # 参数
    /// - `target_node_id`：目标节点 ID，None 跑完整图。
    /// - `force_rerun`：true 全量重跑（全部节点重置）；false 增量模式
    ///   （播种上一 run 的 state：仅重置 Running/Failed/Skipped，保留 Completed 缓存）。
    pub async fn run_to_node(
        &self,
        target_node_id: Option<String>,
        force_rerun: bool,
    ) -> Result<(), String> {
        info!(target = ?target_node_id, force_rerun, "GraphExecutor starting execution");

        // 0. 执行前环检测（back 边豁免）+ target 存在性校验（早于置 Running，
        //    无效 target 直接报错，避免图状态被推进后空跑收尾）。
        {
            let session = self.session.lock().await;
            if let Err(e) = cycle::detect_cycle(self.exec_graph(&session)) {
                return Err(format!("Graph validation failed: {e}"));
            }
            if let Some(t) = target_node_id.as_deref() {
                if !self.exec_graph(&session).nodes.iter().any(|n| n.id == t) {
                    return Err(format!("target node not found: {t}"));
                }
            }
        }

        // 1. 准备运行：会话置 Running；播种运行态；建 run 目录（三件套）。
        //    锁不嵌套：session/run_state 守卫各自限定作用域，await 前结束作用域。
        let state = {
            let mut session = self.session.lock().await;
            session.status = SessionStatus::Running;
            session.updated_at = Utc::now().to_rfc3339();
            self.persist(&session);

            // 播种：增量模式保留上一 run 的 Completed 缓存（崩溃恢复/run-to-here）；
            // 入参变化时丢弃上一 state（全部重跑），避免新 inputs 被旧缓存吞掉。
            let prev = if force_rerun {
                None
            } else {
                let prev_run = self.store.latest_run_id(&self.session_id);
                let prev = match prev_run {
                    Some(prev_id) => self.store.load_run_state(&self.session_id, &prev_id)?,
                    None => None,
                };
                match prev {
                    Some(p) if p.start_inputs == Some(self.start_inputs.clone()) => Some(p),
                    _ => None,
                }
            };
            let mut state = RunState::seeded(
                &self.run_id,
                self.exec_graph(&session),
                prev.as_ref(),
                force_rerun,
            );
            state.status.clone_into(&mut session.status);
            state.start_inputs = Some(self.start_inputs.clone());
            inject_named_spaces(
                &mut state.node_outputs,
                self.exec_graph(&session),
                &session.conversation_variables,
            );
            state
        };
        *self.run_state.lock().await = state;

        self.store
            .create_run(&self.session_id, &self.run_id, &self.current_graph().await)?;
        self.persist_run_state().await;
        self.notify_run_state().await;
        {
            let session = self.session.lock().await;
            self.notify_session(&session);
        }
        self.emit_progress(GraphPhase::Start, None, None).await;

        // 2. 调度表：出边邻接 + 各节点入度（Join 汇聚语义：入度归零才入队）。
        //    以执行图（invoke 时为发布快照）为准，draft 差异不参与调度。
        let (outgoing, mut pending_inputs, wait_any) = {
            let session = self.session.lock().await;
            build_schedule(self.exec_graph(&session))
        };

        // 2a. run-to-node 剪枝：scope = target 的祖先闭包 ∪ {target}（back 边不
        //     回溯）。无关支路不参与调度——根不入队、激活目标过滤，避免「执行当
        //     前节点」连带跑通其他支路；target 为 None 时 scope 视为全图，行为不变。
        let scope: Option<HashSet<String>> = match target_node_id.as_deref() {
            None => None,
            Some(t) => {
                let session = self.session.lock().await;
                Some(ancestor_scope(self.exec_graph(&session), t))
            }
        };

        // 2b. 根节点入 ready_queue：入度为 0 的节点即根（对齐 Dify「无前驱节点
        //     即根」语义）——Start 节点 + 无入边的独立源节点（如文本输入），
        //     后者不再因未入队而永远 pending；scope 剪枝下只入 target 祖先闭包
        //     内的根，其余支路的根保持 Pending。
        let mut ready_queue: VecDeque<String> = VecDeque::new();
        let mut iteration_count: HashMap<String, i32> = HashMap::new();
        const MAX_TOTAL_ITERATIONS: i32 = 200;
        let mut total_iterations = 0i32;

        {
            let session = self.session.lock().await;
            ready_queue.extend(
                Self::seed_roots(self.exec_graph(&session), &pending_inputs).filter(|id| {
                    match &scope {
                        Some(s) => s.contains(id),
                        None => true,
                    }
                }),
            );
        }

        // 3. 执行循环（wave 并发）。
        let mut reached_target = false;
        let mut paused = false;
        while !ready_queue.is_empty() {
            // wave 间取消检查：置位后标记 Interrupted 并收尾。
            if self.cancelled.load(Ordering::Relaxed) {
                self.finalize_run(SessionStatus::Interrupted, Some("用户取消执行".into()))
                    .await;
                return Ok(());
            }
            total_iterations += ready_queue.len() as i32;
            if total_iterations > MAX_TOTAL_ITERATIONS {
                let err = self
                    .handle_execution_error(
                        "Maximum total iterations reached. Possible infinite loop.".to_string(),
                    )
                    .await;
                return Err(err);
            }

            // 3a. 本 wave 全部节点（drain，后续 push 进下一 wave）。
            let wave: Vec<String> = ready_queue.drain(..).collect();
            for node_id in &wave {
                let it = *iteration_count.entry(node_id.clone()).or_insert(0);
                iteration_count.insert(node_id.clone(), it + 1);
                info!(node_id = %node_id, iteration = it, wave_size = wave.len(), "Executing node (wave)");
            }

            // 3b. 并发收集输入 + 并发执行。
            let gather_futs = wave.iter().map(|id| self.gather_inputs(id));
            let inputs = join_all(gather_futs).await;
            // 节点开始执行即推送进度：前端聚焦跟随「正在执行」的节点；
            // 完成后仍推送一次刷新 completed 计数（同 id 由前端去重，不引发二次聚焦）。
            for id in &wave {
                self.emit_progress(GraphPhase::Progress, Some(id.clone()), None)
                    .await;
            }
            let exec_futs = wave
                .into_iter()
                .zip(inputs)
                .map(|(id, input)| self.execute_node(id, input));
            let wave_results: Vec<(String, NodeResult)> = join_all(exec_futs).await;

            // 3c. 串行处理结果。
            for (node_id, result) in wave_results {
                match result {
                    Ok(output) => {
                        // HITL 暂停：节点已由 execute_node 置 AwaitingInput 并推送
                        // 表单请求；不激活出边（下游等提交回填后的增量续跑），本
                        // wave 其余结果处理完后退出执行循环。
                        if output
                            .get(handler::human_input::AWAITING_INPUT_KEY)
                            .is_some()
                        {
                            paused = true;
                            continue;
                        }

                        let matched_ports: HashSet<String> = output
                            .get("__matched_port")
                            .and_then(|v| v.as_str())
                            .map(|s| s.split(',').map(|p| p.trim().to_string()).collect())
                            .unwrap_or_default();

                        // target 停止点：跳过本节点的入度递减/激活（不向下游传播），
                        // usage 汇聚与完成进度照常——「执行到该节点为止，含其输出
                        // 落盘」。wave 内其余 scope 内结果继续处理，wave 末统一终止。
                        let is_target = target_node_id.as_deref() == Some(node_id.as_str());

                        // 入度递减：激活边目标归零 / back 边重入的才入队（Join 语义）；
                        // scope 过滤防无关支路节点被激活入队。
                        let outgoing_edges =
                            outgoing.get(&node_id).map(Vec::as_slice).unwrap_or(&[]);
                        let targets = if is_target {
                            Vec::new()
                        } else {
                            let all = activation_targets(
                                outgoing_edges,
                                &matched_ports,
                                &mut pending_inputs,
                                &wait_any,
                            );
                            match &scope {
                                None => all,
                                Some(s) => all.into_iter().filter(|(t, _)| s.contains(t)).collect(),
                            }
                        };

                        // usage 累加到整图聚合（会话级累计，run 级用量已在节点完成时写入）。
                        let usage_value = output.get("usage").unwrap_or(&output);
                        if let Some(usage) = UsageStats::from_value(usage_value) {
                            let mut session = self.session.lock().await;
                            session.total_usage.add(&usage);
                            debug!(
                                node_id = %node_id,
                                prompt = usage.prompt_tokens,
                                completion = usage.completion_tokens,
                                "Accumulated token usage"
                            );
                        }
                        {
                            let mut run_state = self.run_state.lock().await;
                            enqueue_targets(&mut run_state, &mut ready_queue, targets);
                        }
                        // 完成时再推一次：刷新 completed 计数（同 id 前端去重，不引发二次聚焦）。
                        self.emit_progress(GraphPhase::Progress, Some(node_id.clone()), None)
                            .await;

                        if is_target {
                            info!(target_node = %node_id, "Reached target node, stopping after this wave");
                            reached_target = true;
                        }
                    }
                    Err(e) => {
                        if self
                            .route_node_error(
                                &node_id,
                                &mut ready_queue,
                                &outgoing,
                                &mut pending_inputs,
                                &wait_any,
                                e.clone(),
                            )
                            .await
                            .is_ok()
                        {
                            continue;
                        }
                        return Err(self.handle_execution_error(e).await);
                    }
                }
            }

            if paused {
                self.finalize_run(SessionStatus::AwaitingInput, Some("等待人工输入".into()))
                    .await;
                return Ok(());
            }
            if reached_target {
                break;
            }
        }

        // 4. 收尾：Completed / PartialSucceeded（有节点经错误策略恢复）+ 落盘 + 推送。
        let final_status = if self.handled_failures.load(Ordering::Relaxed) {
            SessionStatus::PartialSucceeded
        } else {
            SessionStatus::Completed
        };
        self.finalize_run(final_status, None).await;
        Ok(())
    }

    /// 收集指向节点的所有入边输出：`inputs[target_port|source_id]` + `__meta` 源信息。
    pub(crate) async fn gather_inputs(&self, node_id: &str) -> Value {
        // 两锁不嵌套：先取执行图快照（session 锁），再按入边收集运行态输出（run_state 锁）。
        let graph = {
            let session = self.session.lock().await;
            self.exec_graph(&session).clone()
        };
        let run_state = self.run_state.lock().await;
        let mut inputs = serde_json::Map::new();
        let mut node_meta = serde_json::Map::new();
        for edge in graph.edges.iter().filter(|e| e.target == node_id) {
            let Some(output) = run_state.node_outputs.get(&edge.source) else {
                continue;
            };
            let key = edge
                .target_port
                .clone()
                .unwrap_or_else(|| edge.source.clone());
            inputs.insert(key, output.clone());
            if let Some(source_node) = graph.nodes.iter().find(|n| n.id == edge.source) {
                node_meta.insert(
                    edge.source.clone(),
                    serde_json::json!({
                        "label": source_node.label,
                        "node_type": source_node.node_type,
                    }),
                );
            }
        }
        Value::Object(serde_json::Map::from_iter([
            ("inputs".to_string(), Value::Object(inputs)),
            (
                "__meta".to_string(),
                serde_json::json!({ "nodes": node_meta }),
            ),
        ]))
    }

    /// 执行单个节点：缓存命中 → 标记 Running → 分发 handler → 写回运行态与缓存。
    ///
    /// 返回 `(node_id, result)`：node_id 按值带回（wave 并发 future 不允许借用
    /// 闭包局部变量），供调用方串行处理结果。
    pub(crate) async fn execute_node(
        &self,
        node_id: String,
        input_data: Value,
    ) -> (String, NodeResult) {
        self.execute_node_impl(node_id, input_data, true, None)
            .await
    }

    /// 执行单个节点（绕过增量缓存）：迭代容器逐轮调度子节点用——每轮必须真实
    /// 重跑，上一轮的 Completed 输出不得复用。
    ///
    /// `round_scope` 为本轮轮池（迭代开始输出 + 已完成子节点输出）：handler 内
    /// 变量解析优先读轮池，实现逐轮隔离（并行轮次互不串扰）；None = 主循环路径。
    pub(crate) async fn execute_node_uncached(
        &self,
        node_id: String,
        input_data: Value,
        round_scope: Option<HashMap<String, Value>>,
    ) -> (String, NodeResult) {
        self.execute_node_impl(node_id, input_data, false, round_scope)
            .await
    }

    /// 节点执行管线（`use_cache = false` 时跳过步骤 1 的增量缓存命中）。
    async fn execute_node_impl(
        &self,
        node_id: String,
        input_data: Value,
        use_cache: bool,
        round_scope: Option<HashMap<String, Value>>,
    ) -> (String, NodeResult) {
        // 0. 节点执行前取消检查。
        if self.cancelled.load(Ordering::Relaxed) {
            return (node_id, Err("Execution cancelled".to_string()));
        }

        // 1. 增量缓存命中：直接复用上一 run 播种的输出。
        if use_cache {
            let run_state = self.run_state.lock().await;
            if run_state.node_status.get(&node_id) == Some(&NodeStatus::Completed)
                && run_state.cache_versions.contains_key(&node_id)
                && run_state.node_outputs.contains_key(&node_id)
            {
                debug!(node_id = %node_id, "Cache hit, skipping execution");
                let output = run_state
                    .node_outputs
                    .get(&node_id)
                    .cloned()
                    .unwrap_or(Value::Null);
                return (node_id, Ok(output));
            }
        }

        // 2. wave 内并发限流（缓存命中跳过，无需占用许可）。
        let _permit = match self.concurrency.clone().acquire_owned().await {
            Ok(permit) => permit,
            Err(e) => return (node_id, Err(format!("并发信号量获取失败: {e}"))),
        };

        // 3. 标记 Running + journal + 增量事件（节点定义取执行图：invoke 为快照）。
        let (node_type, policy) = {
            let session = self.session.lock().await;
            let Some(node) = self
                .exec_graph(&session)
                .nodes
                .iter()
                .find(|n| n.id == node_id)
            else {
                let err = format!("Node {node_id} not found");
                return (node_id, Err(err));
            };
            (node.node_type.clone(), node.error_policy())
        };
        {
            let mut run_state = self.run_state.lock().await;
            run_state
                .node_status
                .insert(node_id.clone(), NodeStatus::Running);
            self.append_journal(RunJournalEvent::NodeStarted {
                node_id: node_id.clone(),
                ts: Utc::now().to_rfc3339(),
            });
            self.emit_node_status(&node_id, NodeStatus::Running, None);
        }
        let started_at = std::time::Instant::now();

        // 4. 分发 handler 执行（按 retry_config 重试；耗尽后按错误策略处理）。
        let output = match self
            .dispatch_with_policy(&node_id, &node_type, &policy, input_data, round_scope)
            .await
        {
            Ok(v) => v,
            Err(e) => return (node_id, Err(e)),
        };

        // 5. 写回运行态（结果/缓存/耗时/用量）+ journal + 增量事件。
        //    HITL 暂停：human_input 节点输出携带 sentinel——置 AwaitingInput
        //    （不写缓存、不落 NodeCompleted），journal/WS 推送表单请求，主循环
        //    识别后提前退出；恢复由提交端点回填输出 + 增量续跑。
        if node_type == NodeType::HumanInput
            && output
                .get(handler::human_input::AWAITING_INPUT_KEY)
                .is_some()
        {
            let duration_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
            let payload = &output[handler::human_input::AWAITING_INPUT_KEY];
            let prompt = payload
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let fields: Vec<super::model::HumanField> = payload
                .get("fields")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            {
                let mut run_state = self.run_state.lock().await;
                run_state
                    .node_status
                    .insert(node_id.clone(), NodeStatus::AwaitingInput);
                run_state
                    .node_outputs
                    .insert(node_id.clone(), output.clone());
                run_state
                    .node_durations_ms
                    .insert(node_id.clone(), duration_ms);
                self.append_journal(RunJournalEvent::HumanInputRequested {
                    node_id: node_id.clone(),
                    ts: Utc::now().to_rfc3339(),
                    prompt: prompt.clone(),
                    fields: fields.clone(),
                });
                self.persist_run_state_locked(&run_state);
            }
            self.emit_node_status(&node_id, NodeStatus::AwaitingInput, None);
            if !self.dry_run {
                let _ = self.events.send(OrchestrationEvent::HumanInputRequested {
                    run_id: self.run_id.clone(),
                    node_id: node_id.clone(),
                    prompt,
                    fields,
                });
            }
            return (node_id, Ok(output));
        }
        {
            let usage = output
                .get("usage")
                .and_then(UsageStats::from_value)
                .or_else(|| UsageStats::from_value(&output));
            let duration_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
            let mut run_state = self.run_state.lock().await;
            run_state
                .node_status
                .insert(node_id.clone(), NodeStatus::Completed);
            run_state
                .node_outputs
                .insert(node_id.clone(), output.clone());
            run_state
                .cache_versions
                .insert(node_id.clone(), uuid::Uuid::new_v4().to_string());
            run_state
                .node_durations_ms
                .insert(node_id.clone(), duration_ms);
            if let Some(u) = &usage {
                run_state.node_usage.insert(node_id.clone(), u.clone());
                run_state.usage.add(u);
            }

            if node_type == NodeType::Loop {
                let matched_port = output
                    .get("__matched_port")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let it = run_state.iterations.entry(node_id.clone()).or_insert(0);
                match matched_port {
                    "back" => *it += 1,
                    "next" => *it = 0,
                    _ => {}
                }
            }

            self.append_journal(RunJournalEvent::NodeCompleted {
                node_id: node_id.clone(),
                ts: Utc::now().to_rfc3339(),
                duration_ms,
                usage: usage.clone(),
            });
            self.persist_run_state_locked(&run_state);
            self.emit_node_status(&node_id, NodeStatus::Completed, None);
            self.emit_node_result(&node_id, &output);
        }
        (node_id, Ok(output))
    }

    /// handler 分发 + 重试 + default-value 错误策略（对齐 Dify `retry_config` /
    /// `error_strategy: default-value`）。
    ///
    /// - `retry_config.retry_enabled`：失败后按 `max_retries` 次、`retry_interval`
    ///   毫秒间隔重试（重试间检查取消标记）；
    /// - 重试耗尽仍失败且 `error_strategy == default-value`：输出默认值继续
    ///   （节点按 Completed 处理，错误记入 `node_errors` + journal，供 Inspector
    ///   提示；计入 partial_succeeded 终态）；
    /// - 其余失败原样上抛（由 `route_node_error` 做 fail-branch/on_error 路由）。
    async fn dispatch_with_policy(
        &self,
        node_id: &str,
        node_type: &NodeType,
        policy: &ErrorPolicy,
        input_data: Value,
        round_scope: Option<HashMap<String, Value>>,
    ) -> Result<Value, String> {
        let max_attempts = policy.max_attempts();
        let interval = policy.retry_interval();
        let mut last_err: Option<String> = None;
        for attempt in 0..max_attempts {
            if attempt > 0 {
                if self.cancelled.load(Ordering::Relaxed) {
                    return Err("Execution cancelled".to_string());
                }
                info!(node_id = %node_id, attempt, "Retrying node after failure");
                tokio::time::sleep(interval).await;
            }
            match handler::dispatch(
                self,
                node_id,
                node_type,
                input_data.clone(),
                round_scope.clone(),
            )
            .await
            {
                Ok(v) => return Ok(v),
                Err(e) => last_err = Some(e),
            }
        }
        let error = last_err.unwrap_or_default();

        if policy.error_strategy.as_ref() == Some(&ErrorStrategy::DefaultValue) {
            warn!(node_id = %node_id, error = %error, "Node failed, applying default-value outputs");
            self.handled_failures.store(true, Ordering::Relaxed);
            {
                let mut run_state = self.run_state.lock().await;
                run_state
                    .node_errors
                    .insert(node_id.to_string(), error.clone());
            }
            self.append_journal(RunJournalEvent::NodeFailed {
                node_id: node_id.to_string(),
                ts: Utc::now().to_rfc3339(),
                error,
            });
            let mut output = policy.default_output();
            // 声明全部常规输出端口命中（对齐 Dify：默认值沿正常出边继续执行），
            // 否则带 source_port 的出边因 matched_port 缺失不激活、下游不执行。
            let ports: Vec<String> = {
                let session = self.session.lock().await;
                session
                    .graph
                    .nodes
                    .iter()
                    .find(|n| n.id == node_id)
                    .map(|n| {
                        let meta = n
                            .metadata
                            .clone()
                            .unwrap_or_else(|| n.node_type.default_metadata());
                        meta.outputs.into_iter().map(|p| p.name).collect()
                    })
                    .unwrap_or_default()
            };
            if !ports.is_empty() {
                output["__matched_port"] = Value::String(ports.join(","));
            }
            return Ok(output);
        }
        Err(error)
    }

    /// 节点级错误处理：标记 Failed + 查找 on_error 出边注入错误上下文。
    ///
    /// 错误边按 `ON_ERROR_PORT` 端口激活（复用入度递减，Join 语义一致）；错误
    /// 上下文写入**失败节点的输出位**，on_error 目标经 `gather_inputs` 读取
    /// （inputs 键 = target_port 或失败节点 id，含 failed_node_id / message 字段）。
    ///
    /// `error_strategy == fail-branch` 时同时接受 `fail-branch` 端口出边（对齐
    /// Dify `edge_source_handle`），命中策略恢复时计入 partial_succeeded 终态。
    ///
    /// 返回 Ok(()) 表示已路由到错误分支继续执行；Err(error) 表示无错误出边，
    /// 调用方应 fallback 到整图失败。
    async fn route_node_error(
        &self,
        failed_node_id: &str,
        ready_queue: &mut VecDeque<String>,
        outgoing: &HashMap<String, Vec<Edge>>,
        pending_inputs: &mut HashMap<String, usize>,
        wait_any: &HashSet<String>,
        error: String,
    ) -> Result<(), String> {
        {
            let mut run_state = self.run_state.lock().await;
            run_state
                .node_status
                .insert(failed_node_id.to_string(), NodeStatus::Failed);
            run_state
                .node_errors
                .insert(failed_node_id.to_string(), error.clone());
            // 清除缓存，避免增量执行跳过 Failed 节点。
            run_state.cache_versions.remove(failed_node_id);

            self.append_journal(RunJournalEvent::NodeFailed {
                node_id: failed_node_id.to_string(),
                ts: Utc::now().to_rfc3339(),
                error: error.clone(),
            });
            self.persist_run_state_locked(&run_state);
            self.emit_node_status(failed_node_id, NodeStatus::Failed, Some(error.clone()));
        }

        // 错误分支出边：`__on_error__` 端口边始终生效；仅 fail-branch 策略节点
        // 额外接受 `fail-branch` 端口（对齐 Dify error_strategy）作为失败分支。
        let policy = {
            let session = self.session.lock().await;
            self.exec_graph(&session)
                .nodes
                .iter()
                .find(|n| n.id == failed_node_id)
                .map(super::model::Node::error_policy)
                .unwrap_or_default()
        };
        let accept_fail_branch = policy.error_strategy.as_ref() == Some(&ErrorStrategy::FailBranch);
        let error_edges: Vec<Edge> = outgoing
            .get(failed_node_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
            .iter()
            .filter(|e| {
                let p = e.source_port.as_deref();
                p == Some(ON_ERROR_PORT) || (accept_fail_branch && p == Some(FAIL_BRANCH_PORT))
            })
            .cloned()
            .collect();
        if error_edges.is_empty() {
            return Err(error);
        }
        if accept_fail_branch {
            self.handled_failures.store(true, Ordering::Relaxed);
        }

        let matched_ports: HashSet<String> = error_edges
            .iter()
            .filter_map(|e| e.source_port.clone())
            .collect();
        let targets = activation_targets(&error_edges, &matched_ports, pending_inputs, wait_any);

        let error_context = serde_json::json!({
            "failed_node_id": failed_node_id,
            "message": error,
        });
        {
            let mut run_state = self.run_state.lock().await;
            run_state
                .node_outputs
                .insert(failed_node_id.to_string(), error_context);
            enqueue_targets(&mut run_state, ready_queue, targets);
        }
        warn!(node_id = %failed_node_id, "Node failed, routed to on_error targets");
        Ok(())
    }

    /// 整图失败：持久化 Failed 状态 + 发射失败 end 事件，返回原始错误。
    async fn handle_execution_error(&self, error: String) -> String {
        error!(error = %error, "Graph execution failed");
        self.finalize_run(SessionStatus::Failed, Some(error.clone()))
            .await;
        error
    }

    /// 运行收尾：会话级状态 + 运行态终态落盘 + 全量/进度推送。
    async fn finalize_run(&self, status: SessionStatus, message: Option<String>) {
        // 会话变量回写：assign 节点本次 run 的 conversation 命名空间写入同步到
        // 会话（跨 run 存续）；先取运行态快照再锁会话，避免锁序倒挂。
        let conversation = self
            .run_state
            .lock()
            .await
            .node_outputs
            .get(CONVERSATION_NODE_ID)
            .cloned();
        {
            let mut session = self.session.lock().await;
            if let Some(Value::Object(map)) = conversation {
                let vars: HashMap<String, Value> = map.into_iter().collect();
                if vars != session.conversation_variables {
                    session.conversation_variables = vars;
                }
            }
            session.status = status.clone();
            session.updated_at = Utc::now().to_rfc3339();
            self.persist(&session);
            self.notify_session(&session);
        }
        {
            let mut run_state = self.run_state.lock().await;
            // 终态收敛：收尾时仍在 Running 的节点（同 wave 并发被停止/失败打断、
            // 结果未被主循环处理）统一置 Failed 并广播，避免画布节点永远显示
            // 「运行中」而 run 已是终态。
            let sweep_message = if status == SessionStatus::Interrupted {
                "执行已停止"
            } else {
                "运行中断"
            };
            let running_nodes: Vec<String> = run_state
                .node_status
                .iter()
                .filter(|(_, s)| **s == NodeStatus::Running)
                .map(|(id, _)| id.clone())
                .collect();
            for node_id in running_nodes {
                run_state
                    .node_status
                    .insert(node_id.clone(), NodeStatus::Failed);
                run_state
                    .node_errors
                    .insert(node_id.clone(), sweep_message.to_string());
                run_state.cache_versions.remove(&node_id);
                self.append_journal(RunJournalEvent::NodeFailed {
                    node_id: node_id.clone(),
                    ts: Utc::now().to_rfc3339(),
                    error: sweep_message.to_string(),
                });
                self.emit_node_status(
                    &node_id,
                    NodeStatus::Failed,
                    Some(sweep_message.to_string()),
                );
            }
            run_state.status = status.clone();
            run_state.finished_at = Some(Utc::now().to_rfc3339());
            self.persist_run_state_locked(&run_state);
        }
        self.notify_run_state().await;
        self.emit_progress(GraphPhase::End, None, message).await;
        info!(session_id = %self.session_id, run_id = %self.run_id, ?status, "运行收尾完成");
    }

    /// 当前图定义快照（run 目录 graph.json 用；invoke 时为发布快照）。
    async fn current_graph(&self) -> OrchestrationGraph {
        let session = self.session.lock().await;
        self.exec_graph(&session).clone()
    }

    /// 持久化当前会话快照（定义态）。
    fn persist(&self, session: &OrchestrationSession) {
        if self.dry_run {
            return;
        }
        if let Err(e) = self.store.save_session(session) {
            error!(error = %e, "保存编排会话失败");
        }
    }

    /// 持久化运行态（state.json）。
    async fn persist_run_state(&self) {
        let run_state = self.run_state.lock().await;
        self.persist_run_state_locked(&run_state);
    }

    /// 持久化运行态（已持有锁版本）。
    fn persist_run_state_locked(&self, run_state: &RunState) {
        if self.dry_run {
            return;
        }
        if let Err(e) = self
            .store
            .save_run_state(&self.session_id, &self.run_id, run_state)
        {
            error!(error = %e, "保存运行态失败");
        }
    }

    /// 广播定义态 session 全量（连接建立 / run 起止）。
    pub(crate) fn notify_session(&self, session: &OrchestrationSession) {
        if self.dry_run {
            return;
        }
        let _ = self.events.send(OrchestrationEvent::Session {
            session: session.clone(),
        });
    }

    /// 广播运行态全量（连接建立 / run 起止）。
    pub(crate) async fn notify_run_state(&self) {
        if self.dry_run {
            return;
        }
        let run = self.run_state.lock().await.clone();
        let _ = self.events.send(OrchestrationEvent::RunState { run });
    }

    /// 广播节点状态增量。
    pub(crate) fn emit_node_status(
        &self,
        node_id: &str,
        status: NodeStatus,
        error: Option<String>,
    ) {
        if self.dry_run {
            return;
        }
        let _ = self.events.send(OrchestrationEvent::NodeStatus {
            node_id: node_id.to_string(),
            status,
            error,
        });
    }

    /// 广播节点输出增量。
    pub(crate) fn emit_node_result(&self, node_id: &str, result: &Value) {
        if self.dry_run {
            return;
        }
        let _ = self.events.send(OrchestrationEvent::NodeResult {
            node_id: node_id.to_string(),
            result: result.clone(),
        });
    }

    /// 广播节点流式文本增量（Agent 节点实时预览；journal 同步落盘供回放）。
    pub(crate) fn emit_node_delta(&self, node_id: &str, seq: u64, delta: &str) {
        if self.dry_run {
            return;
        }
        let _ = self.events.send(OrchestrationEvent::NodeDelta {
            node_id: node_id.to_string(),
            seq,
            delta: delta.to_string(),
        });
    }

    /// 节点进度心跳发射器（`'static`：供 comfy 工作流执行等长任务回调持有，
    /// 无法借用 `&self` 的场景）。文案经 NodeDelta WS 事件推送到节点卡流式
    /// 预览区（运行中实时显示，完成后随状态切换消失）；心跳为瞬态反馈，不落
    /// journal（与 Agent 节点流式文本的 journal 回放不同，保持运行日志精简）。
    pub(crate) fn progress_emitter(&self, node_id: &str) -> impl Fn(&str) + Send + Sync {
        let dry_run = self.dry_run;
        let emit = node_delta_emitter(&self.events, node_id);
        move |text: &str| {
            if !dry_run {
                emit(text);
            }
        }
    }

    /// 广播节点工具调用事件（Agent 节点实时状态；journal 同步落盘供回放）。
    pub(crate) fn emit_node_tool_call(
        &self,
        node_id: &str,
        ts: &str,
        tool: &str,
        phase: &str,
        status: Option<&str>,
    ) {
        if self.dry_run {
            return;
        }
        let _ = self.events.send(OrchestrationEvent::NodeToolCall {
            node_id: node_id.to_string(),
            ts: ts.to_string(),
            tool: tool.to_string(),
            phase: phase.to_string(),
            status: status.map(String::from),
        });
    }

    /// 广播图级进度事件（session/run_state 数据在各自锁内提取快照；锁不嵌套、不跨 await 持锁）。
    pub(crate) async fn emit_progress(
        &self,
        phase: GraphPhase,
        current_node_id: Option<String>,
        message: Option<String>,
    ) {
        let (graph, session_id, status) = {
            let session = self.session.lock().await;
            (
                self.exec_graph(&session).clone(),
                session.id.clone(),
                session.status.clone(),
            )
        };
        let (total_nodes, completed_nodes, failed_nodes) = {
            let run_state = self.run_state.lock().await;
            count_nodes_by_status(&graph, &run_state)
        };
        let progress = GraphProgress {
            session_id,
            phase,
            status,
            total_nodes,
            completed_nodes,
            failed_nodes,
            current_node_id,
            message,
        };
        let _ = self.events.send(OrchestrationEvent::Progress { progress });
    }
}

/// 节点流式文本增量发射器（独立纯函数便于单测）：持有事件通道克隆 + 自增 seq，
/// 返回 `'static` 闭包供长任务回调（comfy 进度心跳）跨 await 持有。
fn node_delta_emitter(
    events: &broadcast::Sender<OrchestrationEvent>,
    node_id: &str,
) -> impl Fn(&str) + Send + Sync {
    let events = events.clone();
    let node_id = node_id.to_string();
    let seq = AtomicU64::new(0);
    move |delta: &str| {
        let seq = seq.fetch_add(1, Ordering::Relaxed);
        let _ = events.send(OrchestrationEvent::NodeDelta {
            node_id: node_id.clone(),
            seq,
            delta: format!("{delta}\n"),
        });
    }
}

/// 统计图中各状态节点数量（运行态权威：从 [`RunState`] 计数）。
fn count_nodes_by_status(
    graph: &super::model::OrchestrationGraph,
    run_state: &RunState,
) -> (usize, usize, usize) {
    let total = graph.nodes.len();
    let mut completed = 0usize;
    let mut failed = 0usize;
    for node in &graph.nodes {
        match run_state.node_status.get(&node.id) {
            Some(NodeStatus::Completed) => completed += 1,
            Some(NodeStatus::Failed) => failed += 1,
            _ => {}
        }
    }
    (total, completed, failed)
}

// ---------------------------------------------------------------------------
// 调度决策（纯函数，便于单测）
// ---------------------------------------------------------------------------

/// env/conversation 命名空间虚拟节点注入（对齐 Dify VariablePool 的
/// `[env, x]` / `[conversation, x]` 分段寻址）：以命名空间为 node_id 播种进
/// 变量池，下游模板 `{{#env.x#}}` / `{{#conversation.x#}}` 复用现有点号路径
/// 解析。每次 run 播种时覆盖写入（env 取当前执行图定义；conversation 取会话
/// 最新持久化值），增量复用的旧缓存不会携带陈旧命名空间。
pub(crate) fn inject_named_spaces(
    node_outputs: &mut HashMap<String, Value>,
    graph: &OrchestrationGraph,
    conversation_variables: &HashMap<String, Value>,
) {
    let env_obj: serde_json::Map<String, Value> = graph
        .environment_variables
        .iter()
        .map(|v| (v.name.clone(), v.value.clone()))
        .collect();
    node_outputs.insert(ENV_NODE_ID.to_string(), Value::Object(env_obj));
    node_outputs.insert(
        CONVERSATION_NODE_ID.to_string(),
        Value::Object(
            conversation_variables
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        ),
    );
}

/// 调度表：`(出边邻接, 入度表, wait_any 集合)`，由 [`build_schedule`] 预计算。
pub(crate) type ScheduleTables = (
    HashMap<String, Vec<Edge>>,
    HashMap<String, usize>,
    HashSet<String>,
);

/// 预计算调度表：出边邻接表 + 各节点入度。
///
/// 入度仅统计**非 back 边**且按「来源节点」去重——同一来源经 IF/ELSE 两个端口
/// 指向同一目标只计 1（互斥分支不同时激活，按边数计会永不归零）；悬空边忽略。
///
/// 返回 `(出边邻接, 入度表, wait_any 集合)`：声明 `WaitAny` 策略且至少有一条
/// 非 back 入边的 Join 节点，入度钳制为 1（任一直连上游完成即激活）。
/// 主循环与迭代子图调度共用。
pub(crate) fn build_schedule(graph: &super::model::OrchestrationGraph) -> ScheduleTables {
    let node_ids: HashSet<&str> = graph.nodes.iter().map(|n| n.id.as_str()).collect();
    let mut outgoing: HashMap<String, Vec<Edge>> = HashMap::new();
    let mut pending_inputs: HashMap<String, usize> = HashMap::new();
    let mut counted: HashSet<(&str, &str)> = HashSet::new();
    for edge in &graph.edges {
        if !node_ids.contains(edge.source.as_str()) || !node_ids.contains(edge.target.as_str()) {
            continue;
        }
        outgoing
            .entry(edge.source.clone())
            .or_default()
            .push(edge.clone());
        if !edge.is_back_edge.unwrap_or(false)
            && counted.insert((edge.source.as_str(), edge.target.as_str()))
        {
            *pending_inputs.entry(edge.target.clone()).or_insert(0) += 1;
        }
    }
    // WaitAny 语义节点：入度钳制为 1（首个到达的上游归零入队；迟到分支由
    // activation_targets 吸收，不重跑）。Join 按 strategy 声明；Aggregator 天然
    // wait_any（互斥分支只有命中的在变量池中，等全量汇入会死锁）。
    let mut wait_any: HashSet<String> = HashSet::new();
    for node in &graph.nodes {
        let wait_any_node = match node.node_type {
            NodeType::Aggregator => true,
            NodeType::Join => {
                node.config
                    .as_ref()
                    .and_then(|c| serde_json::from_value::<JoinNodeConfig>(c.clone()).ok())
                    .map(|c| c.strategy)
                    .unwrap_or_default()
                    == JoinStrategy::WaitAny
            }
            _ => false,
        };
        if wait_any_node && pending_inputs.get(node.id.as_str()).copied().unwrap_or(0) > 0 {
            wait_any.insert(node.id.clone());
            pending_inputs.insert(node.id.clone(), 1);
        }
    }
    (outgoing, pending_inputs, wait_any)
}

/// target 的祖先闭包 ∪ {target}：沿入边反向 BFS。
///
/// back 边不回溯——它是 Loop 重做指令而非数据依赖，回溯会把 Loop 体节点误纳
/// 入执行范围；悬空边忽略。run-to-node 调度剪枝用：scope 外支路不入队。
fn ancestor_scope(graph: &super::model::OrchestrationGraph, target: &str) -> HashSet<String> {
    let node_ids: HashSet<&str> = graph.nodes.iter().map(|n| n.id.as_str()).collect();
    let mut incoming: HashMap<&str, Vec<&str>> = HashMap::new();
    for edge in &graph.edges {
        if !node_ids.contains(edge.source.as_str())
            || !node_ids.contains(edge.target.as_str())
            || edge.is_back_edge.unwrap_or(false)
        {
            continue;
        }
        incoming
            .entry(edge.target.as_str())
            .or_default()
            .push(edge.source.as_str());
    }
    let mut scope: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<&str> = VecDeque::new();
    if node_ids.contains(target) {
        scope.insert(target.to_string());
        queue.push_back(target);
    }
    while let Some(id) = queue.pop_front() {
        for src in incoming.get(id).into_iter().flatten() {
            if scope.insert((*src).to_string()) {
                queue.push_back(src);
            }
        }
    }
    scope
}

/// 出边激活判定：端口标注为**可选过滤条件**——无端口边是执行顺序边，恒激活
/// （Start/Assign/Aggregator 等节点输出带 `__matched_port`，但其出边只表达执行
/// 顺序，不得因输出声明了命中端口而断链）；带端口边（分支/错误端口）仅当输出
/// 声明的 `__matched_port`（可逗号分隔多个）包含该端口时激活。
fn edge_activates(edge: &Edge, matched_ports: &HashSet<String>) -> bool {
    match edge.source_port.as_deref() {
        None => true,
        Some(p) => matched_ports.contains(p),
    }
}

/// 节点完成后依据激活出边计算待入队目标（纯调度决策，便于单测）。
///
/// - 非 back 边：目标入度递减（同一目标在本事件内只递减一次），**归零才入队**；
///   递减前已为零视为 Loop 重入下溢，入队并要求重置缓存；
/// - back 边：目标直接入队并要求重置缓存（Loop 打回重做）；
/// - wait_any 目标（Join WaitAny）：入度已钳制为 1，首个到达 1→0 入队；
///   后续到达的分支吸收（入度已为 0 不入队不重跑）。
///
/// 返回 `(target_id, is_reentry)` 列表（迭代子图调度复用）。
pub(crate) fn activation_targets(
    outgoing: &[Edge],
    matched_ports: &HashSet<String>,
    pending_inputs: &mut HashMap<String, usize>,
    wait_any: &HashSet<String>,
) -> Vec<(String, bool)> {
    let mut targets: Vec<(String, bool)> = Vec::new();
    let mut decremented: HashSet<String> = HashSet::new();
    for edge in outgoing {
        if !edge_activates(edge, matched_ports) {
            continue;
        }
        let target = edge.target.clone();
        if edge.is_back_edge.unwrap_or(false) {
            if !targets.iter().any(|(t, _)| *t == target) {
                targets.push((target, true));
            }
            continue;
        }
        if decremented.insert(target.clone()) {
            let pending = pending_inputs.entry(target.clone()).or_insert(0);
            if wait_any.contains(target.as_str()) {
                if *pending > 0 {
                    *pending -= 1;
                    if *pending == 0 && !targets.iter().any(|(t, _)| *t == target) {
                        targets.push((target, false));
                    }
                }
            } else {
                let was_zero = *pending == 0;
                if *pending > 0 {
                    *pending -= 1;
                }
                if *pending == 0 && !targets.iter().any(|(t, _)| *t == target) {
                    targets.push((target, was_zero));
                }
            }
        }
    }
    targets
}

/// 激活目标入队（含 Loop 重入缓存重置）。
///
/// `is_reentry` 目标（back 边直接激活 / 入度下溢）若已 Completed，清除运行态
/// 缓存强制重跑；正常归零入队的目标不动（保留增量缓存）。
fn enqueue_targets(
    run_state: &mut RunState,
    ready_queue: &mut VecDeque<String>,
    targets: Vec<(String, bool)>,
) {
    for (target_id, is_reentry) in targets {
        if is_reentry && run_state.node_status.get(&target_id) == Some(&NodeStatus::Completed) {
            run_state
                .node_status
                .insert(target_id.clone(), NodeStatus::Pending);
            run_state.cache_versions.remove(&target_id);
            run_state.node_outputs.remove(&target_id);
        }
        if !ready_queue.contains(&target_id) {
            ready_queue.push_back(target_id);
        }
    }
}

#[cfg(test)]
#[path = "executor_tests.rs"]
mod tests;
