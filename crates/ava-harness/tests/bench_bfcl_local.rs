//! BFCL v4 多轮评测 harness（真实 API，按「真实 API 调用」约定执行）。
//!
//! 基准：Berkeley Function-Calling Leaderboard v4 多轮四类
//! （base / miss_func / miss_param / long_context），抽样等距 10 条/类（可经
//! `BFCL_LIMIT` 调整）。执行语义与官方对齐：
//! - 工具文档：BFCL JSON 文档经 Python sidecar 转为 OpenAI schema（原生 FC）；
//! - env 执行：官方 `execute_multi_turn_func_call`，实例状态跨轮持久；
//! - 评分：官方 `multi_turn_checker`（每轮 state-match + response 子序列）；
//! - miss_func：初始隐藏 holdout 函数，holdout 轮补入工具并注入官方话术；
//! - 步数上限：官方 `MAXIMUM_STEP_LIMIT = 20`/轮，超限整条记 force_terminated。
//!
//! 运行方式（需 local 供应商可达）：
//! `cargo test -p ava-harness --test bench_bfcl_local -- --ignored --nocapture`
//!
//! 环境变量：`BFCL_BENCH_DIR`（默认 `.ava-test\bench`）、`BFCL_LIMIT`（默认 10）、
//! `BFCL_CATEGORIES`（逗号分隔，默认全部四类）。结果落
//! `<bench>/results/bfcl_detail.jsonl` 与 `bfcl_summary.json`。
//!
//! sidecar 查找顺序：`<bench>/sidecar/bfcl_sidecar.py`（本地覆盖）→
//! 仓库内置 `tests/bfcl_sidecar/bfcl_sidecar.py`；gorilla 检出根经 `BFCL_ROOT`
//! 注入（`<bench>/gorilla/berkeley-function-call-leaderboard`，需含 bfcl_eval 包）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ava_harness::{
    AgentContext, AgentMessage, AgentTool, AgentToolResult, LoopConfig, ProviderLlmStream, ToolExecutionMode,
    ToolFailure, ToolProgressFn, run_agent_loop,
};
use ava_providers::openai_compat::{OpenAiClient, OpenAiConfig};
use ava_providers::{Provider, ToolCall, ToolDefinition};
use common::full_convert;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

/// local 供应商（见项目规范「冒烟测试统一使用 local 供应商」）。
const BASE_URL: &str = "http://127.0.0.1/v1";
const API_KEY: &str = "sk-redacted-for-open-source";
const MODEL: &str = "Qwen3.8-27B";

const CATEGORIES: [&str; 4] = ["multi_turn_base", "multi_turn_miss_func", "multi_turn_miss_param", "multi_turn_long_context"];

/// 官方单轮步数上限（`bfcl_eval.constants.default_prompts.MAXIMUM_STEP_LIMIT`）。
const STEP_LIMIT: usize = 20;

/// 评测系统提示：对齐官方多轮 FC 语义（去输出格式约束，原生 tool call）。
const BENCH_SYSTEM_PROMPT: &str = "You are an expert in composing functions. You are given a user request and a set of possible functions. Based on the request, you will need to make one or more function/tool calls to achieve the purpose. If none of the functions can be used, point it out. If the given request lacks the parameters required by the function, also point it out.\n\nAt each turn, you should try your best to complete the tasks requested by the user within the current turn. Continue to output functions to call until you have fulfilled the user's request to the best of your ability. Once you have no more functions to call, the system will consider the current turn complete and proceed to the next turn or task.";

fn bench_dir() -> std::path::PathBuf {
    std::env::var("BFCL_BENCH_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::path::PathBuf::from(".ava-test/bench"))
}

fn limit_per_category() -> usize {
    std::env::var("BFCL_LIMIT").ok().and_then(|v| v.parse().ok()).unwrap_or(10)
}

fn categories() -> Vec<String> {
    match std::env::var("BFCL_CATEGORIES") {
        Ok(csv) => csv.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
        Err(_) => CATEGORIES.iter().map(ToString::to_string).collect(),
    }
}

// ---------------------------------------------------------------------------
// Python sidecar 客户端（stdio JSON-lines；请求经公平锁串行化保序）
// ---------------------------------------------------------------------------

struct SidecarClient {
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    stdout: Mutex<BufReader<ChildStdout>>,
    next_id: AtomicU64,
    /// 公平 FIFO 锁：工具执行顺序 == 调用数组顺序（与官方串行执行一致）。
    rpc_lock: tokio::sync::Mutex<()>,
}

impl SidecarClient {
    fn spawn(script: &std::path::Path, bfcl_root: &std::path::Path) -> Self {
        let mut child = Command::new("python")
            .arg(script)
            .env("BFCL_ROOT", bfcl_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn python sidecar");
        let stdin = child.stdin.take().expect("sidecar stdin");
        let stdout = child.stdout.take().expect("sidecar stdout");
        Self {
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            stdout: Mutex::new(BufReader::new(stdout)),
            next_id: AtomicU64::new(1),
            rpc_lock: tokio::sync::Mutex::new(()),
        }
    }

    /// 串行请求（获取公平锁 → 写请求 → 读响应）。
    ///
    /// 公平锁故意跨 await 持有：同一时刻仅一个在途 RPC，保证工具执行顺序 ==
    /// 调用数组顺序（与官方串行执行一致）。
    #[allow(clippy::await_holding_invalid_type)]
    async fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        let _guard = self.rpc_lock.lock().await;
        self.request_locked(method, params).await
    }

    /// 已持有 `rpc_lock` 的请求变体（供工具执行侧先记录调用再发请求）。
    async fn request_locked(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let line = json!({"id": id, "method": method, "params": params}).to_string();
        {
            let mut writer = self.stdin.lock().unwrap();
            writeln!(writer, "{line}").map_err(|e| format!("sidecar write: {e}"))?;
            writer.flush().map_err(|e| format!("sidecar flush: {e}"))?;
        }
        loop {
            let mut buf = String::new();
            let n = self
                .stdout
                .lock()
                .unwrap()
                .read_line(&mut buf)
                .map_err(|e| format!("sidecar read: {e}"))?;
            if n == 0 {
                return Err("sidecar stdout closed".into());
            }
            let resp: Value = serde_json::from_str(buf.trim()).map_err(|e| format!("sidecar decode: {e}: {buf}"))?;
            if resp.get("id").and_then(Value::as_u64) == Some(id) {
                return if let Some(err) = resp.get("error") {
                    Err(err.as_str().unwrap_or_default().to_string())
                } else {
                    Ok(resp.get("result").cloned().unwrap_or(Value::Null))
                };
            }
        }
    }

    /// 获取公平锁（不发请求）——供工具执行侧保证「记录→执行」原子序。
    async fn lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.rpc_lock.lock().await
    }
}

impl Drop for SidecarClient {
    fn drop(&mut self) {
        if let Ok(child) = self.child.get_mut() {
            let _ = child.kill();
        }
    }
}

// ---------------------------------------------------------------------------
// BFCL 数据结构
// ---------------------------------------------------------------------------

#[derive(serde::Deserialize)]
struct BfclMessage {
    #[allow(dead_code)]
    role: String,
    content: Value,
}

#[derive(serde::Deserialize)]
struct BfclEntry {
    id: String,
    #[serde(default)]
    question: Vec<Vec<BfclMessage>>,
    #[serde(default)]
    initial_config: Value,
    #[serde(default)]
    involved_classes: Vec<String>,
    #[serde(default)]
    missed_function: BTreeMap<String, Vec<String>>,
}

#[derive(serde::Deserialize)]
struct GroundTruthEntry {
    id: String,
    ground_truth: Vec<Vec<String>>,
}

fn load_jsonl(path: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

/// 等距抽样：`total` 条中取 `limit` 条，步长 `total / limit`（确定性可复现）。
fn sample_indices(total: usize, limit: usize) -> Vec<usize> {
    let stride = (total / limit).max(1);
    (0..limit).map(|i| i * stride).filter(|i| *i < total).collect()
}

// ---------------------------------------------------------------------------
// ava 工具适配：BFCL 函数 → AgentTool（调用转发 sidecar 执行）
// ---------------------------------------------------------------------------

struct BfclEntryExec {
    entry_id: String,
    class_names: Vec<String>,
    initial_config: Value,
    long_context: bool,
}

struct BfclTool {
    def: ToolDefinition,
    client: Arc<SidecarClient>,
    exec: Arc<BfclEntryExec>,
    /// 当前轮已执行调用（`{name, arguments}`），由 harness 每轮清空。
    recorder: Arc<Mutex<Vec<Value>>>,
}

impl AgentTool for BfclTool {
    fn definition(&self) -> ToolDefinition {
        self.def.clone()
    }

    /// 公平锁内「记录→执行」原子完成（guard 故意跨 await：记录顺序 == 实际执行
    /// 顺序 == 工具调用数组顺序，join_all 按序轮询 + tokio Mutex FIFO）。
    #[allow(clippy::await_holding_invalid_type)]
    fn execute(
        &self,
        call: &ToolCall,
        _cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let client = self.client.clone();
        let exec = self.exec.clone();
        let recorder = self.recorder.clone();
        let name = call.name.clone();
        let arguments = call.arguments.clone();
        Box::pin(async move {
            // 公平锁内「记录→执行」原子完成：记录顺序 == 实际执行顺序 ==
            // 工具调用数组顺序（join_all 按序轮询 + tokio Mutex FIFO）。
            let guard = client.lock().await;
            recorder.lock().unwrap().push(json!({"name": name, "arguments": arguments}));
            let params = json!({
                "entry_id": exec.entry_id,
                "class_names": exec.class_names,
                "initial_config": exec.initial_config,
                "long_context": exec.long_context,
                "calls": [{"name": name, "arguments": arguments}],
            });
            let response = client.request_locked("execute", params).await;
            drop(guard);
            match response {
                Ok(result) => {
                    let results = result.get("results").and_then(Value::as_array).cloned().unwrap_or_default();
                    let text = results.into_iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect::<Vec<_>>().join("\n");
                    Ok(AgentToolResult::text(text))
                }
                Err(err) => Ok(AgentToolResult::text(format!("Error during execution: {err}"))),
            }
        })
    }
}

/// 由 sidecar 工具文档构建 ava 工具集。
fn build_tools(
    client: &Arc<SidecarClient>,
    exec: &Arc<BfclEntryExec>,
    recorder: &Arc<Mutex<Vec<Value>>>,
    tools_doc: &[Value],
) -> Vec<Arc<dyn AgentTool>> {
    tools_doc
        .iter()
        .map(|t| {
            let function = &t["function"];
            let def = ToolDefinition {
                name: function["name"].as_str().unwrap_or_default().to_string(),
                description: function["description"].as_str().map(ToOwned::to_owned),
                input_schema: function["parameters"].clone(),
            };
            Arc::new(BfclTool {
                def,
                client: client.clone(),
                exec: exec.clone(),
                recorder: recorder.clone(),
            }) as Arc<dyn AgentTool>
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 单条评测
// ---------------------------------------------------------------------------

struct EntryOutcome {
    id: String,
    category: String,
    valid: bool,
    error_type: String,
    error_message: String,
    error_details: Value,
    turns: usize,
    tool_calls: usize,
    per_turn_calls: Vec<usize>,
    called_functions: Vec<String>,
    duration: Duration,
}

async fn run_entry(
    client: &Arc<SidecarClient>,
    stream: &Arc<dyn ava_harness::LlmStream>,
    cancel: &CancellationToken,
    emit: &ava_harness::EventSink,
    entry: &BfclEntry,
    ground_truth: &[Vec<String>],
    category: &str,
) -> EntryOutcome {
    let started = Instant::now();
    let long_context = category.ends_with("long_context");
    let is_miss_func = category.ends_with("miss_func");

    // miss_func：初始隐藏全部 holdout 函数。
    let mut excluded: Vec<String> = if is_miss_func {
        entry.missed_function.values().flatten().cloned().collect()
    } else {
        Vec::new()
    };
    excluded.sort();
    excluded.dedup();

    let exec = Arc::new(BfclEntryExec {
        entry_id: entry.id.clone(),
        class_names: entry.involved_classes.clone(),
        initial_config: entry.initial_config.clone(),
        long_context,
    });
    let recorder: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));

    let tools_doc = client
        .request(
            "list_tools",
            json!({"class_names": exec.class_names, "exclude": excluded}),
        )
        .await
        .expect("list_tools");
    let holdout_message = tools_doc["holdout_user_message"]
        .as_str()
        .unwrap_or("I have updated some more functions you can choose from. What about now?")
        .to_string();
    let mut context = AgentContext::new();
    context.system_prompt = Some(BENCH_SYSTEM_PROMPT.into());
    context.tools = build_tools(client, &exec, &recorder, tools_doc["tools"].as_array().unwrap_or(&Vec::new()));

    let mut model_calls: Vec<Vec<Vec<Value>>> = Vec::new();
    let mut force_quit = false;
    let mut inference_error: Option<String> = None;
    let mut total_calls = 0usize;
    let mut per_turn_calls: Vec<usize> = Vec::new();
    let mut error_details = Value::Null;

    for (turn_idx, turn_messages) in entry.question.iter().enumerate() {
        recorder.lock().unwrap().clear();

        // miss_func holdout 轮：补入函数文档 + 注入官方话术（该轮无用户消息）。
        let holdout_funcs = if is_miss_func {
            entry.missed_function.get(&turn_idx.to_string()).cloned().unwrap_or_default()
        } else {
            Vec::new()
        };
        let prompts: Vec<AgentMessage> = if !holdout_funcs.is_empty() {
            let mut still_excluded = excluded.clone();
            still_excluded.retain(|f| !holdout_funcs.contains(f));
            let refreshed = client
                .request(
                    "list_tools",
                    json!({"class_names": exec.class_names, "exclude": still_excluded}),
                )
                .await
                .expect("list_tools (holdout)");
            context.tools =
                build_tools(client, &exec, &recorder, refreshed["tools"].as_array().unwrap_or(&Vec::new()));
            vec![AgentMessage::user_text(holdout_message.clone())]
        } else {
            turn_messages
                .iter()
                .map(|m| AgentMessage::user_text(m.content.as_str().unwrap_or_default()))
                .collect()
        };

        let mut config = LoopConfig::new(MODEL, full_convert());
        config.tool_execution = ToolExecutionMode::Sequential;
        config.max_tool_steps = Some((STEP_LIMIT + 1) as u32);

        match run_agent_loop(prompts, &mut context, &config, cancel, stream.clone(), emit.clone()).await {
            Ok(_messages) => {}
            Err(err) => {
                inference_error = Some(format!("run_agent_loop: {err}"));
                break;
            }
        }

        let calls = recorder.lock().unwrap().clone();
        total_calls += calls.len();
        per_turn_calls.push(calls.len());
        if calls.len() > STEP_LIMIT {
            force_quit = true;
            break;
        }
        model_calls.push(vec![calls]);
    }

    let turns_planned = entry.question.len();
    let (valid, error_type, error_message) = if force_quit {
        (false, "multi_turn:force_terminated".into(), format!("exceeded {STEP_LIMIT} steps in a turn"))
    } else if let Some(err) = inference_error {
        (false, "multi_turn:inference_error".into(), err)
    } else if model_calls.len() != turns_planned {
        (false, "multi_turn:force_terminated".into(), format!("completed {} / {} turns", model_calls.len(), turns_planned))
    } else {
        match client
            .request(
                "score",
                json!({
                    "entry_id": entry.id,
                    "category": category,
                    "class_names": exec.class_names,
                    "initial_config": exec.initial_config,
                    "long_context": long_context,
                    "model_calls": model_calls,
                    "ground_truth": ground_truth,
                }),
            )
            .await
        {
            Ok(result) => {
                let score = &result["score"];
                let valid = score["valid"].as_bool().unwrap_or(false);
                let error_type = score["error_type"].as_str().unwrap_or_default().to_string();
                let error_message = score["error_message"].as_str().unwrap_or_default().to_string();
                error_details = {
                    // 只保留差异/缺失摘要，丢弃完整实例状态（过大）。
                    let details = score.get("details").cloned().unwrap_or(Value::Null);
                    match details {
                        Value::Object(map) => Value::Object(
                            map.into_iter()
                                .filter(|(k, _)| k == "differences" || k == "missing_items")
                                .collect(),
                        ),
                        other => other,
                    }
                };
                (valid, error_type, error_message)
            }
            Err(err) => (false, "multi_turn:scoring_error".into(), err),
        }
    };

    EntryOutcome {
        id: entry.id.clone(),
        category: category.to_string(),
        valid,
        error_type,
        error_message,
        error_details,
        turns: turns_planned,
        tool_calls: total_calls,
        per_turn_calls,
        called_functions: {
            let mut funcs: Vec<String> = model_calls
                .iter()
                .flatten()
                .flatten()
                .filter_map(|c| c["name"].as_str().map(ToOwned::to_owned))
                .collect();
            funcs.sort();
            funcs.dedup();
            funcs
        },
        duration: started.elapsed(),
    }
}

// ---------------------------------------------------------------------------
// 主测试：四类抽样 × 真实 API
// ---------------------------------------------------------------------------

#[tokio::test]
#[ignore = "真实 API 基准评测：需 local 供应商可达，耗时较长"]
async fn bench_bfcl_multi_turn_local() {
    let dir = bench_dir();
    // sidecar 查找顺序：`<bench>/sidecar/`（本地覆盖）→ 仓库内置 `tests/bfcl_sidecar/`。
    let sidecar_script = {
        let local = dir.join("sidecar").join("bfcl_sidecar.py");
        if local.exists() {
            local
        } else {
            std::path::PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/bfcl_sidecar/bfcl_sidecar.py"
            ))
        }
    };
    let bfcl_root = dir.join("gorilla").join("berkeley-function-call-leaderboard");
    let data_dir = bfcl_root.join("bfcl_eval").join("data");
    let results_dir = dir.join("results");
    std::fs::create_dir_all(&results_dir).expect("create results dir");

    let client = Arc::new(SidecarClient::spawn(&sidecar_script, &bfcl_root));
    assert_eq!(client.request("ping", json!({})).await.unwrap(), "pong", "sidecar not ready");

    let provider: Arc<dyn Provider> =
        Arc::new(OpenAiClient::new(OpenAiConfig::new(BASE_URL, Some(API_KEY.into()))));
    let stream: Arc<dyn ava_harness::LlmStream> = Arc::new(ProviderLlmStream::new(provider));
    let cancel = CancellationToken::new();
    let emit: ava_harness::EventSink = Arc::new(|_event: ava_harness::AgentEvent| {});

    let limit = limit_per_category();
    let categories = categories();
    println!("BFCL v4 multi-turn bench: categories={categories:?}, limit={limit}, model={MODEL}");

    let detail_path = results_dir.join("bfcl_detail.jsonl");
    let mut detail_file = std::fs::File::create(&detail_path).expect("create detail file");
    let mut all_outcomes: Vec<EntryOutcome> = Vec::new();
    let bench_started = Instant::now();

    for category in &categories {
        let entries_lines = load_jsonl(&data_dir.join(format!("BFCL_v4_{category}.json")));
        let gt_lines = load_jsonl(
            &data_dir
                .join("possible_answer")
                .join(format!("BFCL_v4_{category}.json")),
        );
        let ground_truths: BTreeMap<String, Vec<Vec<String>>> = gt_lines
            .iter()
            .filter_map(|l| serde_json::from_str::<GroundTruthEntry>(l).ok())
            .map(|g| (g.id, g.ground_truth))
            .collect();

        let indices = sample_indices(entries_lines.len(), limit);
        println!("--- {category}: {}/{} entries, indices={:?} ---", indices.len(), entries_lines.len(), indices);

        for idx in indices {
            let entry: BfclEntry = serde_json::from_str(&entries_lines[idx]).expect("parse entry");
            let ground_truth = ground_truths.get(&entry.id).cloned().unwrap_or_default();
            let outcome = run_entry(&client, &stream, &cancel, &emit, &entry, &ground_truth, category).await;
            println!(
                "[{}] {} -> {} ({}, calls={}, {:.1}s)",
                outcome.category,
                outcome.id,
                if outcome.valid { "PASS" } else { "FAIL" },
                if outcome.error_type.is_empty() { "-" } else { &outcome.error_type },
                outcome.tool_calls,
                outcome.duration.as_secs_f32(),
            );
            let detail = json!({
                "id": outcome.id,
                "category": outcome.category,
                "valid": outcome.valid,
                "error_type": outcome.error_type,
                "error_message": outcome.error_message.chars().take(2000).collect::<String>(),
                "error_details": outcome.error_details,
                "turns": outcome.turns,
                "tool_calls": outcome.tool_calls,
                "per_turn_calls": outcome.per_turn_calls,
                "called_functions": outcome.called_functions,
                "duration_ms": outcome.duration.as_millis() as u64,
            });
            writeln!(detail_file, "{detail}").expect("write detail");
            detail_file.flush().expect("flush detail");
            all_outcomes.push(outcome);
        }
    }

    // 汇总：分类别准确率、错误类型分布、平均调用量。
    let mut summary = serde_json::Map::new();
    for category in &categories {
        let items: Vec<&EntryOutcome> = all_outcomes.iter().filter(|o| &o.category == category).collect();
        let total = items.len();
        let passed = items.iter().filter(|o| o.valid).count();
        let mut error_types: BTreeMap<String, u64> = BTreeMap::new();
        for o in &items {
            if !o.valid {
                *error_types.entry(o.error_type.clone()).or_default() += 1;
            }
        }
        let avg_calls = if total > 0 {
            items.iter().map(|o| o.tool_calls as f64).sum::<f64>() / total as f64
        } else {
            0.0
        };
        summary.insert(
            category.clone(),
            json!({
                "total": total,
                "passed": passed,
                "accuracy": if total > 0 { passed as f64 / total as f64 } else { 0.0 },
                "error_types": error_types,
                "avg_tool_calls": (avg_calls * 100.0).round() / 100.0,
            }),
        );
    }
    let total = all_outcomes.len();
    let passed = all_outcomes.iter().filter(|o| o.valid).count();
    let summary_doc = json!({
        "model": MODEL,
        "bench": "BFCL_v4_multi_turn",
        "limit_per_category": limit,
        "total": total,
        "passed": passed,
        "accuracy": if total > 0 { passed as f64 / total as f64 } else { 0.0 },
        "wall_time_ms": bench_started.elapsed().as_millis() as u64,
        "categories": Value::Object(summary),
    });
    std::fs::write(results_dir.join("bfcl_summary.json"), serde_json::to_string_pretty(&summary_doc).unwrap())
        .expect("write summary");
    println!("=== SUMMARY ===\n{}", serde_json::to_string_pretty(&summary_doc).unwrap());
    println!("detail: {}", detail_path.display());
}
