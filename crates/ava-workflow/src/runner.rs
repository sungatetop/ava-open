//! 执行器：步骤树解释 + journal 重放 + 并发 / 预算 / 重试 / 取消。
//!
//! 执行语义：
//! - agent 调用前先查 journal（key 命中即重放：不占并发、不计预算）；
//! - live 调用经信号量限流，临界区内检查预算与取消；
//! - Dead 结果自动重试 1 次（取消不重试）；组内降级为 Null，顶层失败整 run；
//! - 取消（kill）不记录 journal 条目，断点恢复时该调用重新 live 执行。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::future::join_all;
use serde_json::{Map, Value};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use crate::errors::WorkflowError;
use crate::event::WorkflowEvent;
use crate::journal::{agent_call_key, JournalEntry};
use crate::model::{AgentRunParams, AgentRunResult, AgentStep, RunStatus, Step, WorkflowProgram};
use crate::ports::{AgentProgress, AgentRunCtx, BoxFuture, WorkflowPorts};
use crate::template::{render, resolve};

/// 并发默认值与上限。
pub const DEFAULT_MAX_CONCURRENCY: u32 = 3;
pub const MAX_CONCURRENCY_CAP: u32 = 16;

/// run 终态结果。
#[derive(Debug, Clone)]
pub struct RunOutcome {
    pub status: RunStatus,
    pub return_value: Option<Value>,
    pub error: Option<String>,
}

/// run 启动参数。
pub struct RunOptions<'a> {
    pub run_id: &'a str,
    /// 注入 `{{args.*}}` 绑定的调用参数。
    pub args: Value,
    /// 断点恢复来源 run（读取其 journal 供 key 重放）；缺省读自身 run_id 的 journal。
    pub resume_from: Option<&'a str>,
    /// run 级取消令牌（集成层从 TaskRegistry 派生）。
    pub token: CancellationToken,
}

/// agent 失败的处置模式：顶层步骤失败整 run；组内（Parallel/FanOut/Pipeline/Switch/While）
/// 降级为 Null（单个 agent 失败不炸整个 run）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum FailureMode {
    FailRun,
    DegradeToNull,
}

struct Budget {
    total: Option<u64>,
    spent: AtomicU64,
}

impl Budget {
    fn check(&self) -> Result<(), WorkflowError> {
        let Some(total) = self.total else {
            return Ok(());
        };
        let spent = self.spent.load(Ordering::Relaxed);
        if spent >= total {
            Err(WorkflowError::BudgetExceeded { spent, total })
        } else {
            Ok(())
        }
    }

    fn add(&self, tokens: u64) {
        self.spent.fetch_add(tokens, Ordering::Relaxed);
    }
}

struct ExecState<'p> {
    ports: &'p WorkflowPorts,
    run_id: String,
    token: CancellationToken,
    concurrency: Arc<Semaphore>,
    budget: Budget,
    outputs: Mutex<Map<String, Value>>,
    seq: AtomicU64,
    current_phase: Mutex<Option<String>>,
    /// 重放缓存：key → 按 seq 排序的来源条目（同 key 可有多条，如 While 循环体重复调用）。
    replay: HashMap<String, Vec<JournalEntry>>,
    /// 已消费条目：(key, seq)。同 key 多条目按 seq 序逐条消费，支持循环体重放。
    consumed: Mutex<HashSet<(String, u64)>>,
    /// 重放来源与当前 run 是否同一（决定重放命中是否需要回写文件）。
    same_source: bool,
    /// 当前 run 的权威 journal 内容（与文件保持一致）。
    journal_out: Mutex<Vec<JournalEntry>>,
    diverged: AtomicBool,
}

/// 运行一个工作流程序到终态，全程发 [`WorkflowEvent`]。
pub async fn run_program(
    ports: &WorkflowPorts,
    program: &WorkflowProgram,
    options: RunOptions<'_>,
) -> RunOutcome {
    let run_id = options.run_id.to_string();

    if let Err(error) = program.validate() {
        let error_text = error.to_string();
        ports.events.emit(WorkflowEvent::RunStarted {
            run_id: run_id.clone(),
            name: program.name.clone(),
            description: program.description.clone(),
            declared_phases: program.declared_phases.clone(),
        });
        ports.events.emit(WorkflowEvent::RunDone {
            run_id: run_id.clone(),
            status: RunStatus::Failed,
            return_value: None,
            error: Some(error_text.clone()),
        });
        return RunOutcome {
            status: RunStatus::Failed,
            return_value: None,
            error: Some(error_text),
        };
    }

    let source = options.resume_from.unwrap_or(options.run_id);
    let mut entries = ports.journal.read(source).await;
    entries.sort_by_key(|entry| entry.seq);
    let same_source = source == options.run_id;
    let mut replay: HashMap<String, Vec<JournalEntry>> = HashMap::with_capacity(entries.len());
    for entry in &entries {
        replay.entry(entry.key.clone()).or_default().push(entry.clone());
    }

    let concurrency = program
        .max_concurrency
        .unwrap_or(DEFAULT_MAX_CONCURRENCY)
        .clamp(1, MAX_CONCURRENCY_CAP);
    let mut initial_outputs = Map::new();
    initial_outputs.insert("args".to_string(), options.args.clone());
    let state = Arc::new(ExecState {
        ports,
        run_id: run_id.clone(),
        token: options.token.clone(),
        concurrency: Arc::new(Semaphore::new(concurrency as usize)),
        budget: Budget {
            total: program.budget_total_output_tokens,
            spent: AtomicU64::new(0),
        },
        outputs: Mutex::new(initial_outputs),
        seq: AtomicU64::new(0),
        current_phase: Mutex::new(None),
        replay,
        consumed: Mutex::new(HashSet::new()),
        same_source,
        journal_out: Mutex::new(if same_source { entries } else { Vec::new() }),
        diverged: AtomicBool::new(false),
    });

    ports.events.emit(WorkflowEvent::RunStarted {
        run_id: run_id.clone(),
        name: program.name.clone(),
        description: program.description.clone(),
        declared_phases: program.declared_phases.clone(),
    });

    let result = exec_steps(&state, &program.steps, FailureMode::FailRun).await;
    emit_terminal_phase_done(&state);

    let (status, error) = match result {
        Ok(_) => (RunStatus::Completed, None),
        Err(WorkflowError::Aborted) => (RunStatus::Killed, None),
        Err(error) => (RunStatus::Failed, Some(error.to_string())),
    };
    let return_value = program
        .returns
        .as_ref()
        .and_then(|id| state.outputs_snapshot().get(id).cloned());

    ports.events.emit(WorkflowEvent::RunDone {
        run_id: run_id.clone(),
        status,
        return_value: return_value.clone(),
        error: error.clone(),
    });
    tracing::info!(run_id = %run_id, ?status, "workflow run finished");
    RunOutcome {
        status,
        return_value,
        error,
    }
}

fn emit_terminal_phase_done(state: &ExecState<'_>) {
    if let Some(phase) = state
        .current_phase
        .lock()
        .ok()
        .and_then(|mut guard| guard.take())
    {
        state.ports.events.emit(WorkflowEvent::PhaseDone {
            run_id: state.run_id.clone(),
            phase,
        });
    }
}

async fn exec_steps(
    state: &ExecState<'_>,
    steps: &[Step],
    mode: FailureMode,
) -> Result<Vec<Value>, WorkflowError> {
    let mut values = Vec::with_capacity(steps.len());
    for step in steps {
        values.push(exec_step(state, step, mode).await?);
    }
    Ok(values)
}

/// 单步执行入口：步骤树递归（Parallel/Switch 嵌套子步骤）必须装箱为 dyn future，
/// 否则 future 类型无限递归（E0733）。
fn exec_step<'a>(
    state: &'a ExecState<'_>,
    step: &'a Step,
    mode: FailureMode,
) -> BoxFuture<'a, Result<Value, WorkflowError>> {
    Box::pin(exec_step_inner(state, step, mode))
}

async fn exec_step_inner(
    state: &ExecState<'_>,
    step: &Step,
    mode: FailureMode,
) -> Result<Value, WorkflowError> {
    state.check_cancelled()?;
    match step {
        Step::Phase { title, .. } => {
            if let Some(previous) = state
                .current_phase
                .lock()
                .ok()
                .and_then(|mut guard| guard.take())
            {
                state.ports.events.emit(WorkflowEvent::PhaseDone {
                    run_id: state.run_id.clone(),
                    phase: previous,
                });
            }
            if let Ok(mut guard) = state.current_phase.lock() {
                *guard = Some(title.clone());
            }
            state.ports.events.emit(WorkflowEvent::PhaseStarted {
                run_id: state.run_id.clone(),
                phase: title.clone(),
            });
            Ok(Value::Null)
        }
        Step::Log { message } => {
            let rendered = render(message, &state.outputs_snapshot(), &BTreeMap::new(), "log")?;
            state.ports.events.emit(WorkflowEvent::Log {
                run_id: state.run_id.clone(),
                message: rendered,
            });
            Ok(Value::Null)
        }
        Step::Agent(agent) => {
            let value = exec_agent(state, agent, mode, &BTreeMap::new()).await?;
            state.register(&agent.id, value.clone());
            Ok(value)
        }
        Step::Parallel { id, steps } => {
            let futures = steps
                .iter()
                .map(|step| exec_step(state, step, FailureMode::DegradeToNull));
            let value = Value::Array(collect_ok(join_all(futures).await)?);
            state.register(id, value.clone());
            Ok(value)
        }
        Step::FanOut {
            id,
            items_path,
            step,
        } => {
            let items = state.lookup(items_path, "fanout")?;
            let Value::Array(items) = items else {
                return Err(WorkflowError::Template {
                    step: "fanout".to_string(),
                    message: format!("`{items_path}` must resolve to an array"),
                });
            };
            let futures = items.into_iter().map(|item| {
                let extra = BTreeMap::from([("item".to_string(), item)]);
                async move { exec_agent(state, step, FailureMode::DegradeToNull, &extra).await }
            });
            let value = Value::Array(collect_ok(join_all(futures).await)?);
            state.register(id, value.clone());
            Ok(value)
        }
        Step::Pipeline {
            id,
            items_path,
            stages,
        } => {
            let mut results = Vec::new();
            match items_path {
                Some(path) => {
                    let items = state.lookup(path, "pipeline")?;
                    let Value::Array(items) = items else {
                        return Err(WorkflowError::Template {
                            step: "pipeline".to_string(),
                            message: format!("`{path}` must resolve to an array"),
                        });
                    };
                    for item in items {
                        results.push(run_pipeline_chain(state, stages, Some(item)).await?);
                    }
                }
                None => results.push(run_pipeline_chain(state, stages, None).await?),
            }
            let value = if items_path.is_some() {
                Value::Array(results)
            } else {
                results.into_iter().next().unwrap_or(Value::Null)
            };
            state.register(id, value.clone());
            Ok(value)
        }
        Step::Switch {
            id,
            value_path,
            cases,
            default,
        } => {
            let value = state.lookup(value_path, "switch")?;
            let key = match &value {
                Value::String(text) => text.clone(),
                other => serde_json::to_string(other).unwrap_or_default(),
            };
            let branch = cases.get(&key).or(default.as_ref());
            let value = match branch {
                Some(steps) => {
                    Value::Array(exec_steps(state, steps, FailureMode::DegradeToNull).await?)
                }
                None => Value::Null,
            };
            state.register(id, value.clone());
            Ok(value)
        }
        Step::While {
            id,
            until,
            max_iterations,
            body,
        } => {
            let mut last = Value::Null;
            for _ in 0..*max_iterations {
                state.check_cancelled()?;
                let values = exec_steps(state, body, FailureMode::DegradeToNull).await?;
                last = values.into_iter().last().unwrap_or(Value::Null);
                let satisfied = state
                    .lookup_lenient(&until.path)
                    .is_some_and(|value| value == until.expect);
                if satisfied {
                    break;
                }
            }
            state.register(id, last.clone());
            Ok(last)
        }
    }
}

async fn run_pipeline_chain(
    state: &ExecState<'_>,
    stages: &[AgentStep],
    item: Option<Value>,
) -> Result<Value, WorkflowError> {
    let mut prev = item.clone().unwrap_or(Value::Null);
    let mut last = Value::Null;
    for stage in stages {
        let mut extra = BTreeMap::from([("prev".to_string(), prev)]);
        if let Some(item) = &item {
            extra.insert("item".to_string(), item.clone());
        }
        last = exec_agent(state, stage, FailureMode::DegradeToNull, &extra).await?;
        prev = last.clone();
    }
    Ok(last)
}

fn collect_ok(results: Vec<Result<Value, WorkflowError>>) -> Result<Vec<Value>, WorkflowError> {
    let mut values = Vec::with_capacity(results.len());
    for result in results {
        values.push(result?);
    }
    Ok(values)
}

async fn exec_agent(
    state: &ExecState<'_>,
    step: &AgentStep,
    mode: FailureMode,
    extra: &BTreeMap<String, Value>,
) -> Result<Value, WorkflowError> {
    state.check_cancelled()?;
    let step_name = step
        .label
        .as_deref()
        .or(step.id.as_deref())
        .unwrap_or("agent")
        .to_string();
    let prompt = render(&step.prompt, &state.outputs_snapshot(), extra, &step_name)?;
    let phase = step.phase.clone().or_else(|| state.current_phase_snapshot());
    let params = AgentRunParams {
        prompt,
        agent_type: step.agent_type.clone(),
        model: step.model.clone(),
        max_tokens: step.max_tokens,
        max_turns: step.max_turns,
        structured_output: step.structured_output.clone(),
        label: step.label.clone(),
        phase: phase.clone(),
        isolation: step.isolation.clone(),
    };
    let key = agent_call_key(&params);
    let seq = state.next_seq();

    // 1) journal 重放命中：不占并发、不计预算。
    if let Some(entry) = state.try_consume(&key) {
        let result = entry.result.clone();
        state.record_replayed(entry).await;
        emit_agent_done(state, seq, &step_name, &phase, &result);
        return finish_agent(step_name, mode, result);
    }

    // 2) live：首次分歧时截断来源 journal 中未消费条目。
    state.begin_live().await;

    let _permit = state
        .concurrency
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| WorkflowError::Aborted)?;
    state.check_cancelled()?;
    state.check_budget()?;

    state.ports.events.emit(WorkflowEvent::AgentStarted {
        run_id: state.run_id.clone(),
        seq,
        label: step.label.clone(),
        phase: phase.clone(),
    });

    let mut result = run_agent_once(state, &params, seq).await;
    if matches!(result, AgentRunResult::Dead { .. }) && !state.token.is_cancelled() {
        tracing::warn!(run_id = %state.run_id, seq, "agent call failed once, retrying");
        result = run_agent_once(state, &params, seq).await;
    }
    state.budget.add(result_output_tokens(&result));

    // 取消后的中断调用不记录 journal：断点恢复时重新 live 执行。
    if state.token.is_cancelled() {
        return Err(WorkflowError::Aborted);
    }

    state
        .record_live(JournalEntry {
            key,
            seq,
            result: result.clone(),
        })
        .await;
    emit_agent_done(state, seq, &step_name, &phase, &result);
    finish_agent(step_name, mode, result)
}

async fn run_agent_once(
    state: &ExecState<'_>,
    params: &AgentRunParams,
    seq: u64,
) -> AgentRunResult {
    let events = state.ports.events.clone();
    let run_id = state.run_id.clone();
    let on_progress = Arc::new(move |progress: AgentProgress| {
        events.emit(WorkflowEvent::AgentProgress {
            run_id: run_id.clone(),
            seq,
            token_count: progress.token_count,
            tool_count: progress.tool_count,
            last_tool: progress.last_tool,
        });
    });
    let ctx = AgentRunCtx {
        run_id: state.run_id.clone(),
        seq,
        token: state.token.child_token(),
        on_progress: Some(on_progress),
    };
    state.ports.agent_runner.run_agent(params, ctx).await
}

fn emit_agent_done(
    state: &ExecState<'_>,
    seq: u64,
    step_name: &str,
    phase: &Option<String>,
    result: &AgentRunResult,
) {
    state.ports.events.emit(WorkflowEvent::AgentDone {
        run_id: state.run_id.clone(),
        seq,
        label: Some(step_name.to_string()),
        phase: phase.clone(),
        result: result.clone(),
    });
}

/// 将结果转为步骤输出：组内失败降级 Null，顶层失败整 run。
fn finish_agent(
    step_name: String,
    mode: FailureMode,
    result: AgentRunResult,
) -> Result<Value, WorkflowError> {
    match result {
        AgentRunResult::Ok { output, .. } => Ok(output),
        AgentRunResult::Skipped => Ok(Value::Null),
        AgentRunResult::Dead { reason, .. } => match mode {
            FailureMode::DegradeToNull => Ok(Value::Null),
            FailureMode::FailRun => Err(WorkflowError::AgentFailed {
                step: step_name,
                reason,
            }),
        },
    }
}

fn result_output_tokens(result: &AgentRunResult) -> u64 {
    match result {
        AgentRunResult::Ok { output_tokens, .. } => *output_tokens,
        _ => 0,
    }
}

impl<'p> ExecState<'p> {
    fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::Relaxed)
    }

    fn check_cancelled(&self) -> Result<(), WorkflowError> {
        if self.token.is_cancelled() {
            Err(WorkflowError::Aborted)
        } else {
            Ok(())
        }
    }

    fn check_budget(&self) -> Result<(), WorkflowError> {
        self.budget.check()
    }

    fn outputs_snapshot(&self) -> Map<String, Value> {
        match self.outputs.lock() {
            Ok(guard) => guard.clone(),
            Err(_) => Map::new(),
        }
    }

    fn current_phase_snapshot(&self) -> Option<String> {
        self.current_phase
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
    }

    fn register(&self, id: &Option<String>, value: Value) {
        if let Some(id) = id {
            if let Ok(mut outputs) = self.outputs.lock() {
                outputs.insert(id.clone(), value);
            }
        }
    }

    /// 解析 outputs 路径（`args` / 步骤 id）；路径未知或导航失败 → Template 错误。
    fn lookup(&self, path: &str, step: &str) -> Result<Value, WorkflowError> {
        resolve(path, &self.outputs_snapshot(), &BTreeMap::new()).map_err(|message| {
            WorkflowError::Template {
                step: step.to_string(),
                message,
            }
        })
    }

    /// 循环条件的宽容求值：任何失败（含未知绑定）都返回 None（视为「不满足」）。
    fn lookup_lenient(&self, path: &str) -> Option<Value> {
        resolve(path, &self.outputs_snapshot(), &BTreeMap::new()).ok()
    }

    /// journal 重放：key 命中且有未消费条目（同 key 多条按 seq 序逐条消费）→ 返回该条目。
    fn try_consume(&self, key: &str) -> Option<JournalEntry> {
        let entries = self.replay.get(key)?;
        let mut consumed = self.consumed.lock().ok()?;
        entries
            .iter()
            .find(|entry| !consumed.contains(&(key.to_string(), entry.seq)))
            .map(|entry| {
                consumed.insert((key.to_string(), entry.seq));
                entry.clone()
            })
    }

    /// 重放命中记录：同一来源时条目已在文件与内存列表中（无需写入）；
    /// 跨 run 恢复时回写到当前 run 的 journal。
    async fn record_replayed(&self, entry: JournalEntry) {
        if !self.same_source {
            self.append(entry).await;
        }
    }

    /// live 结果记录：内存权威列表 + 文件追加。
    async fn record_live(&self, entry: JournalEntry) {
        self.append(entry).await;
    }

    async fn append(&self, entry: JournalEntry) {
        if let Ok(mut journal) = self.journal_out.lock() {
            journal.push(entry.clone());
        }
        self.ports.journal.append(&self.run_id, entry).await;
    }

    /// 首次 live 调用时，截断来源 journal 中未消费条目（仅同一来源场景需要重写文件）。
    async fn begin_live(&self) {
        if self.diverged.swap(true, Ordering::Relaxed) || !self.same_source {
            return;
        }
        let (kept, changed) = {
            let consumed = match self.consumed.lock() {
                Ok(guard) => guard,
                Err(_) => return,
            };
            let journal = match self.journal_out.lock() {
                Ok(guard) => guard,
                Err(_) => return,
            };
            let kept: Vec<JournalEntry> = journal
                .iter()
                .filter(|entry| consumed.contains(&(entry.key.clone(), entry.seq)))
                .cloned()
                .collect();
            let changed = kept.len() != journal.len();
            (kept, changed)
        };
        if !changed {
            return;
        }
        if let Ok(mut journal) = self.journal_out.lock() {
            *journal = kept.clone();
        }
        self.ports.journal.rewrite(&self.run_id, kept).await;
        tracing::info!(run_id = %self.run_id, "journal diverged, truncated unconsumed entries");
    }
}

#[cfg(test)]
#[path = "runner_tests.rs"]
mod tests;
