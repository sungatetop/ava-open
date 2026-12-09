//! `runner` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::event::WorkflowEvent;
use crate::journal::{InMemoryJournalStore, JournalStore};
use crate::model::{DeadReason, UntilCond};
use crate::ports::{AgentRunner, EventSink};

fn ok_out(output: Value) -> AgentRunResult {
    AgentRunResult::Ok {
        output,
        output_tokens: 1,
        token_count: 1,
        tool_count: 0,
        model: None,
    }
}

fn dead() -> AgentRunResult {
    AgentRunResult::Dead {
        reason: DeadReason::RunnerThrew,
        detail: None,
    }
}

/// 测试桩：按 responder 决定结果，并记录收到的调用参数。
struct MockRunner {
    responder: Box<dyn Fn(&AgentRunParams) -> AgentRunResult + Send + Sync>,
    calls: Mutex<Vec<AgentRunParams>>,
}

impl MockRunner {
    fn new(responder: impl Fn(&AgentRunParams) -> AgentRunResult + Send + Sync + 'static) -> Self {
        Self {
            responder: Box::new(responder),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.lock().map(|calls| calls.len()).unwrap_or(0)
    }

    fn prompts(&self) -> Vec<String> {
        self.calls
            .lock()
            .map(|calls| {
                calls
                    .iter()
                    .map(|params| params.prompt.clone())
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl AgentRunner for MockRunner {
    fn run_agent<'a>(
        &'a self,
        params: &'a AgentRunParams,
        _ctx: AgentRunCtx,
    ) -> BoxFuture<'a, AgentRunResult> {
        Box::pin(async move {
            if let Ok(mut calls) = self.calls.lock() {
                calls.push(params.clone());
            }
            (self.responder)(params)
        })
    }
}

#[derive(Default)]
struct CollectSink {
    events: Mutex<Vec<WorkflowEvent>>,
}

impl EventSink for CollectSink {
    fn emit(&self, event: WorkflowEvent) {
        if let Ok(mut events) = self.events.lock() {
            events.push(event);
        }
    }
}

fn agent(id: &str, prompt: &str) -> AgentStep {
    AgentStep {
        id: Some(id.to_string()),
        prompt: prompt.to_string(),
        agent_type: None,
        model: None,
        max_tokens: None,
        max_turns: None,
        structured_output: None,
        label: None,
        phase: None,
        isolation: None,
    }
}

fn program(steps: Vec<Step>) -> WorkflowProgram {
    WorkflowProgram {
        name: "test".to_string(),
        description: None,
        when_to_use: None,
        declared_phases: Vec::new(),
        steps,
        max_concurrency: None,
        budget_total_output_tokens: None,
        returns: None,
    }
}

fn ports_for(
    runner: Arc<dyn AgentRunner>,
    journal: Arc<dyn JournalStore>,
) -> (WorkflowPorts, Arc<CollectSink>) {
    let sink = Arc::new(CollectSink::default());
    let ports = WorkflowPorts {
        agent_runner: runner,
        events: sink.clone(),
        journal,
    };
    (ports, sink)
}

fn run_options(run_id: &str, args: Value, token: CancellationToken) -> RunOptions<'_> {
    RunOptions {
        run_id,
        args,
        resume_from: None,
        token,
    }
}

#[tokio::test]
async fn serial_run_registers_outputs_renders_templates_and_honors_returns() {
    let runner = Arc::new(MockRunner::new(|params| {
        if params.prompt.starts_with("hello") {
            ok_out(json!({"title": "t1"}))
        } else {
            ok_out(json!({"echo": params.prompt}))
        }
    }));
    let (ports, sink) = ports_for(runner.clone(), Arc::new(InMemoryJournalStore::new()));
    let mut program = program(vec![
        Step::Agent(agent("a", "hello {{args.q}}")),
        Step::Agent(agent("b", "summarize {{a.title}}")),
    ]);
    program.returns = Some("b".to_string());

    let outcome = run_program(&ports, &program, run_options("run-1", json!({"q": "world"}), CancellationToken::new())).await;

    assert_eq!(outcome.status, RunStatus::Completed);
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.return_value, Some(json!({"echo": "summarize t1"})));
    assert_eq!(runner.prompts(), vec!["hello world".to_string(), "summarize t1".to_string()]);

    let events = sink.events.lock().unwrap_or_else(PoisonError::into_inner);
    assert!(matches!(events.first(), Some(WorkflowEvent::RunStarted { .. })));
    assert!(matches!(events.last(), Some(WorkflowEvent::RunDone { status: RunStatus::Completed, .. })));
}

#[tokio::test]
async fn parallel_collects_outputs_in_order_and_degrades_dead_to_null() {
    let runner = Arc::new(MockRunner::new(|params| {
        if params.prompt == "A" {
            ok_out(json!("a-out"))
        } else {
            dead()
        }
    }));
    let (ports, _sink) = ports_for(runner, Arc::new(InMemoryJournalStore::new()));
    let mut program = program(vec![Step::Parallel {
        id: Some("p".to_string()),
        steps: vec![Step::Agent(agent("a", "A")), Step::Agent(agent("b", "B"))],
    }]);
    program.returns = Some("p".to_string());

    let outcome = run_program(&ports, &program, run_options("run-p", json!({}), CancellationToken::new())).await;

    assert_eq!(outcome.status, RunStatus::Completed);
    assert_eq!(outcome.return_value, Some(json!(["a-out", Value::Null])));
}

#[tokio::test]
async fn top_level_dead_fails_run_and_journals_result() {
    let runner = Arc::new(MockRunner::new(|_| dead()));
    let journal = Arc::new(InMemoryJournalStore::new());
    let (ports, _sink) = ports_for(runner, journal.clone());
    let program = program(vec![Step::Agent(agent("a", "p"))]);

    let outcome = run_program(&ports, &program, run_options("run-f", json!({}), CancellationToken::new())).await;

    assert_eq!(outcome.status, RunStatus::Failed);
    assert!(outcome
        .error
        .unwrap_or_default()
        .contains("runner-threw"));
    assert_eq!(journal.read("run-f").await.len(), 1);
}

#[tokio::test]
async fn journal_replay_skips_live_calls() {
    let runner = Arc::new(MockRunner::new(|_| ok_out(json!("out"))));
    let journal = Arc::new(InMemoryJournalStore::new());
    let (ports, _sink) = ports_for(runner.clone(), journal.clone());
    let program = program(vec![Step::Agent(agent("a", "p1")), Step::Agent(agent("b", "p2"))]);

    let first = run_program(&ports, &program, run_options("run-r", json!({}), CancellationToken::new())).await;
    assert_eq!(first.status, RunStatus::Completed);
    assert_eq!(runner.call_count(), 2);
    assert_eq!(journal.read("run-r").await.len(), 2);

    let second = run_program(&ports, &program, run_options("run-r", json!({}), CancellationToken::new())).await;
    assert_eq!(second.status, RunStatus::Completed);
    assert_eq!(runner.call_count(), 2, "replayed calls must not hit the runner");
    assert_eq!(journal.read("run-r").await.len(), 2, "replay must not duplicate entries");
}

#[tokio::test]
async fn prompt_change_diverges_and_rewrites_journal() {
    let runner = Arc::new(MockRunner::new(|_| ok_out(json!("out"))));
    let journal = Arc::new(InMemoryJournalStore::new());
    let (ports, _sink) = ports_for(runner.clone(), journal.clone());

    let v1 = program(vec![Step::Agent(agent("a", "v1"))]);
    let _ = run_program(&ports, &v1, run_options("run-d", json!({}), CancellationToken::new())).await;
    assert_eq!(journal.read("run-d").await.len(), 1);

    let v2 = program(vec![Step::Agent(agent("a", "v2"))]);
    let _ = run_program(&ports, &v2, run_options("run-d", json!({}), CancellationToken::new())).await;

    assert_eq!(runner.call_count(), 2, "key mismatch must re-run live");
    assert_eq!(journal.read("run-d").await.len(), 1, "stale entry must be truncated");
}

#[tokio::test]
async fn budget_exceeded_fails_run_before_second_call() {
    let runner = Arc::new(MockRunner::new(|_| ok_out(json!("out"))));
    let (ports, _sink) = ports_for(runner.clone(), Arc::new(InMemoryJournalStore::new()));
    let mut program = program(vec![Step::Agent(agent("a", "one")), Step::Agent(agent("b", "two"))]);
    program.budget_total_output_tokens = Some(1);

    let outcome = run_program(&ports, &program, run_options("run-b", json!({}), CancellationToken::new())).await;

    assert_eq!(outcome.status, RunStatus::Failed);
    assert!(outcome.error.unwrap_or_default().contains("budget"));
    assert_eq!(runner.call_count(), 1);
}

#[tokio::test]
async fn cancelled_run_reports_killed_and_skips_journal() {
    let token = CancellationToken::new();
    let cancel_during_call = token.clone();
    let runner = Arc::new(MockRunner::new(move |_| {
        cancel_during_call.cancel();
        ok_out(json!("out"))
    }));
    let journal = Arc::new(InMemoryJournalStore::new());
    let (ports, _sink) = ports_for(runner.clone(), journal.clone());

    let outcome = run_program(&ports, &program(vec![Step::Agent(agent("a", "p"))]), run_options("run-c", json!({}), token)).await;

    assert_eq!(outcome.status, RunStatus::Killed);
    assert_eq!(outcome.error, None);
    assert_eq!(runner.call_count(), 1);
    assert_eq!(journal.read("run-c").await.len(), 0, "interrupted call must not be journaled");
}

#[tokio::test]
async fn fanout_expands_items_and_registers_group_output() {
    let runner = Arc::new(MockRunner::new(|params| {
        if params.prompt == "make items" {
            ok_out(json!({"items": [1, 2]}))
        } else {
            ok_out(json!({"handled": params.prompt}))
        }
    }));
    let (ports, _sink) = ports_for(runner.clone(), Arc::new(InMemoryJournalStore::new()));
    let mut program = program(vec![
        Step::Agent(agent("list", "make items")),
        Step::FanOut {
            id: Some("handled".to_string()),
            items_path: "list.items".to_string(),
            step: agent("item", "process {{item}}"),
        },
    ]);
    program.returns = Some("handled".to_string());

    let outcome = run_program(&ports, &program, run_options("run-fan", json!({}), CancellationToken::new())).await;

    assert_eq!(outcome.status, RunStatus::Completed);
    assert_eq!(runner.prompts(), vec!["make items".to_string(), "process 1".to_string(), "process 2".to_string()]);
    assert_eq!(
        outcome.return_value,
        Some(json!([{"handled": "process 1"}, {"handled": "process 2"}]))
    );
}

#[tokio::test]
async fn pipeline_chains_prev_and_item_bindings() {
    let runner = Arc::new(MockRunner::new(|params| ok_out(json!(params.prompt))));
    let (ports, _sink) = ports_for(runner.clone(), Arc::new(InMemoryJournalStore::new()));
    let mut program = program(vec![Step::Pipeline {
        id: Some("chain".to_string()),
        items_path: Some("args.items".to_string()),
        stages: vec![agent("s1", "first {{item}}"), agent("s2", "second {{prev}}")],
    }]);
    program.returns = Some("chain".to_string());

    let outcome = run_program(
        &ports,
        &program,
        run_options("run-pipe", json!({"items": ["x", "y"]}), CancellationToken::new()),
    )
    .await;

    assert_eq!(outcome.status, RunStatus::Completed);
    assert_eq!(
        runner.prompts(),
        vec![
            "first x".to_string(),
            "second first x".to_string(),
            "first y".to_string(),
            "second first y".to_string(),
        ]
    );
    assert_eq!(outcome.return_value, Some(json!(["second first x", "second first y"])));
}

#[tokio::test]
async fn switch_selects_branch_by_registered_value() {
    let runner = Arc::new(MockRunner::new(|params| {
        if params.prompt == "route" {
            ok_out(json!("beta"))
        } else {
            ok_out(json!(format!("ran {}", params.prompt)))
        }
    }));
    let (ports, _sink) = ports_for(runner.clone(), Arc::new(InMemoryJournalStore::new()));
    let mut switch_program = program(vec![
        Step::Agent(agent("route", "route")),
        Step::Switch {
            id: Some("branched".to_string()),
            value_path: "route".to_string(),
            cases: BTreeMap::from([
                ("alpha".to_string(), vec![Step::Agent(agent("x", "alpha path"))]),
                ("beta".to_string(), vec![Step::Agent(agent("y", "beta path"))]),
            ]),
            default: Some(vec![Step::Agent(agent("z", "default path"))]),
        },
    ]);
    switch_program.returns = Some("branched".to_string());

    let first = run_program(&ports, &switch_program, run_options("run-s1", json!({}), CancellationToken::new())).await;

    assert_eq!(first.status, RunStatus::Completed);
    assert_eq!(runner.prompts(), vec!["route".to_string(), "beta path".to_string()]);
    assert_eq!(first.return_value, Some(json!(["ran beta path"])));

    // 未命中且无 default：空操作
    let empty_switch = program(vec![
        Step::Agent(agent("route", "route")),
        Step::Switch {
            id: Some("branched".to_string()),
            value_path: "route".to_string(),
            cases: BTreeMap::from([("alpha".to_string(), vec![Step::Agent(agent("x", "alpha path"))])]),
            default: None,
        },
    ]);
    let second = run_program(&ports, &empty_switch, run_options("run-s2", json!({}), CancellationToken::new())).await;

    assert_eq!(second.status, RunStatus::Completed);
    assert_eq!(
        runner.prompts(),
        vec!["route".to_string(), "beta path".to_string(), "route".to_string()],
        "no branch must execute no extra agent"
    );
    assert_eq!(second.return_value, None);
}

#[tokio::test]
async fn while_loop_caps_iterations_and_replays_duplicate_keys() {
    let runner = Arc::new(MockRunner::new(|_| ok_out(json!({"done": false}))));
    let journal = Arc::new(InMemoryJournalStore::new());
    let (ports, _sink) = ports_for(runner.clone(), journal.clone());
    let mut program = program(vec![Step::While {
        id: Some("loop".to_string()),
        until: UntilCond {
            path: "check.done".to_string(),
            expect: json!(true),
        },
        max_iterations: 3,
        body: vec![Step::Agent(agent("check", "check status"))],
    }]);
    program.returns = Some("loop".to_string());

    let first = run_program(&ports, &program, run_options("run-w", json!({}), CancellationToken::new())).await;

    assert_eq!(first.status, RunStatus::Completed);
    assert_eq!(runner.call_count(), 3, "unsatisfied condition runs to max_iterations");
    assert_eq!(first.return_value, Some(json!({"done": false})));
    assert_eq!(journal.read("run-w").await.len(), 3);

    // 重放：循环体同 key 多条目按 seq 逐条消费，全程无 live 调用
    let second = run_program(&ports, &program, run_options("run-w", json!({}), CancellationToken::new())).await;

    assert_eq!(second.status, RunStatus::Completed);
    assert_eq!(runner.call_count(), 3, "all iterations must replay from journal");
    assert_eq!(journal.read("run-w").await.len(), 3);
}

#[tokio::test]
async fn while_loop_exits_early_when_condition_met() {
    let runner = Arc::new(MockRunner::new(|_| ok_out(json!({"done": true}))));
    let (ports, _sink) = ports_for(runner.clone(), Arc::new(InMemoryJournalStore::new()));
    let mut program = program(vec![Step::While {
        id: Some("loop".to_string()),
        until: UntilCond {
            path: "check.done".to_string(),
            expect: json!(true),
        },
        max_iterations: 5,
        body: vec![Step::Agent(agent("check", "check status"))],
    }]);
    program.returns = Some("loop".to_string());

    let outcome = run_program(&ports, &program, run_options("run-w2", json!({}), CancellationToken::new())).await;

    assert_eq!(outcome.status, RunStatus::Completed);
    assert_eq!(runner.call_count(), 1, "satisfied condition exits after first iteration");
    assert_eq!(outcome.return_value, Some(json!({"done": true})));
}

#[tokio::test]
async fn dead_agent_retries_once_and_journals_final_result() {
    let attempts = Mutex::new(0u32);
    let runner = Arc::new(MockRunner::new(move |_| {
        let mut count = attempts.lock().unwrap_or_else(PoisonError::into_inner);
        *count += 1;
        if *count == 1 {
            dead()
        } else {
            ok_out(json!("recovered"))
        }
    }));
    let journal = Arc::new(InMemoryJournalStore::new());
    let (ports, _sink) = ports_for(runner.clone(), journal.clone());
    let mut program = program(vec![Step::Agent(agent("a", "p"))]);
    program.returns = Some("a".to_string());

    let outcome = run_program(&ports, &program, run_options("run-t", json!({}), CancellationToken::new())).await;

    assert_eq!(outcome.status, RunStatus::Completed);
    assert_eq!(outcome.return_value, Some(json!("recovered")));
    assert_eq!(runner.call_count(), 2, "dead result must be retried once");
    assert_eq!(journal.read("run-t").await.len(), 1, "only the final result is journaled");
}

/// 并发追踪桩：睡眠期间统计最大在飞数，验证信号量配额。
struct ConcurrencyTracker {
    inflight: AtomicU32,
    max_inflight: AtomicU32,
    delay: Duration,
}

impl ConcurrencyTracker {
    fn new(delay: Duration) -> Self {
        Self {
            inflight: AtomicU32::new(0),
            max_inflight: AtomicU32::new(0),
            delay,
        }
    }

    fn max_inflight(&self) -> u32 {
        self.max_inflight.load(Ordering::SeqCst)
    }
}

impl AgentRunner for ConcurrencyTracker {
    fn run_agent<'a>(
        &'a self,
        params: &'a AgentRunParams,
        _ctx: AgentRunCtx,
    ) -> BoxFuture<'a, AgentRunResult> {
        Box::pin(async move {
            let now = self.inflight.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_inflight.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(self.delay).await;
            self.inflight.fetch_sub(1, Ordering::SeqCst);
            ok_out(json!(params.prompt))
        })
    }
}

#[tokio::test]
async fn concurrency_is_limited_by_semaphore() {
    let tracker = Arc::new(ConcurrencyTracker::new(Duration::from_millis(30)));
    let ports = WorkflowPorts {
        agent_runner: tracker.clone(),
        events: Arc::new(CollectSink::default()),
        journal: Arc::new(InMemoryJournalStore::new()),
    };
    let mut program = program(vec![Step::Parallel {
        id: None,
        steps: vec![
            Step::Agent(agent("a", "a")),
            Step::Agent(agent("b", "b")),
            Step::Agent(agent("c", "c")),
            Step::Agent(agent("d", "d")),
        ],
    }]);
    program.max_concurrency = Some(2);

    let outcome = run_program(&ports, &program, run_options("run-cc", json!({}), CancellationToken::new())).await;

    assert_eq!(outcome.status, RunStatus::Completed);
    assert_eq!(
        tracker.max_inflight(),
        2,
        "in-flight calls must reach but never exceed the quota"
    );
}

#[tokio::test]
async fn killed_run_resumes_from_journal_without_rerunning_finished_calls() {
    let token_run1 = CancellationToken::new();
    let cancel_b = token_run1.clone();
    let b_interrupted = AtomicBool::new(false);
    let runner = Arc::new(MockRunner::new(move |params| {
        if params.prompt == "b" && !b_interrupted.swap(true, Ordering::SeqCst) {
            cancel_b.cancel();
        }
        ok_out(json!(format!("out-{}", params.prompt)))
    }));
    let journal = Arc::new(InMemoryJournalStore::new());
    let (ports, _sink) = ports_for(runner.clone(), journal.clone());
    let program = program(vec![Step::Agent(agent("a", "a")), Step::Agent(agent("b", "b"))]);

    // run 1：b 被取消 → killed，仅 a 落 journal
    let first = run_program(&ports, &program, run_options("run-k", json!({}), token_run1)).await;
    assert_eq!(first.status, RunStatus::Killed);
    assert_eq!(journal.read("run-k").await.len(), 1);

    // run 2：resume_from run-k，a 重放、b live 补跑
    let second = run_program(
        &ports,
        &program,
        RunOptions {
            run_id: "run-k2",
            args: json!({}),
            resume_from: Some("run-k"),
            token: CancellationToken::new(),
        },
    )
    .await;

    assert_eq!(second.status, RunStatus::Completed);
    assert_eq!(
        runner.prompts(),
        vec!["a".to_string(), "b".to_string(), "b".to_string()],
        "a must replay, only b reruns live"
    );
    assert_eq!(journal.read("run-k2").await.len(), 2, "replayed entry is written back to the new run");
    assert_eq!(journal.read("run-k").await.len(), 1, "source journal stays untouched");
}
