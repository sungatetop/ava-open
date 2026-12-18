#![allow(deprecated)]
//! z1 总验收 · 流与循环架构场景（计划 `docs/design/ava-dsh-alignment-refactor-plan.md`
//! §7 场景 6/7）：真实 API 冒烟，统一 local 供应商，全程无模拟数据（项目规范
//! 「真实 API 调用」；本地 TCP 代理仅注入传输挂死/透明转发，不伪造模型响应）。
//!
//! 运行（需 local 供应商可达；S6 依赖进程级 env 超时覆盖，与 S7 分开跑；
//! `--test-threads=1` 串行化，防 S6 的 env 覆盖泄漏进同进程并行测试）：
//! `cargo test -p ava-server --test acceptance_stream_local s6_ -- --ignored --nocapture --test-threads=1`
//! `cargo test -p ava-server --test acceptance_stream_local s7_ -- --ignored --nocapture --test-threads=1`
//!
//! - S6 流韧性：本地 TCP 代理回 200 响应头后挂死（不发首字节）——客户端
//!   首字节超时（env `AVA_FIRST_BYTE_TIMEOUT_MIN_SECS=5`）→ 流级重试
//!   （`ProviderRetrying` 事件可见，对齐 dsh `llm/retry-started`）→ 重试连接
//!   透明转发真实网关续跑完成；38 步长任务流稳定性（无空闲超时误杀）。
//! - S7 循环架构：真实工具会话的事件时间戳序断言——`turn → [preStep → step]*`
//!   模板（对齐 dsh agent.ts turn/preStep，见 runner `drive` 模块文档）+
//!   大 tool_result 压缩发生在 preStep（计划 §7；请求体取证：E1 prune-first
//!   裁剪标记入 step-2 请求，不进摘要管线）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ava_harness::compaction::strategy::{
    CompactionConfig, CompactionEmitter, CompactionEvent, CompactionStrategy,
};
use ava_harness::compaction::{Compactor, PersistFn, PersistedCompaction, ProviderSummarizer};
use ava_harness::transcript::{Session, SessionStore};
use ava_harness::{
    run_agent_loop, run_agent_loop_continue, AgentEvent, AgentMessage, EventSink, TurnReason,
};
use ava_providers::openai_compat::{OpenAiClient, OpenAiConfig};
use ava_providers::{ContentBlock, ToolDefinition};
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

/// local 供应商（项目规范「冒烟测试统一使用 local 供应商」）。
const BASE_URL: &str = "http://127.0.0.1/v1";
const API_KEY: &str = "sk-redacted-for-open-source";
const MODEL: &str = "Qwen3.8-27B";

/// 压缩门控点（与 state 验收同款：只下调，避免超大摘要负载）。
const THRESHOLD: u32 = 20_000;

/// 透明转发上游（BASE_URL 的 host:port；http 默认 80）。
const UPSTREAM_HOST: &str = "127.0.0.1";

fn local_provider() -> Arc<dyn ava_providers::provider::Provider> {
    Arc::new(OpenAiClient::new(OpenAiConfig::new(
        BASE_URL,
        Some(API_KEY.into()),
    )))
}

/// 独占临时工作区 + 数据目录（结束清理）。
fn temp_dirs(tag: &str) -> (PathBuf, PathBuf) {
    let ws = std::env::temp_dir().join(format!("ava_acc_ws_{tag}_{}", std::process::id()));
    let data_dir = std::env::temp_dir().join(format!("ava_acc_data_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data_dir);
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    (ws, data_dir)
}

fn cleanup(ws: &Path, data_dir: &Path) {
    let _ = std::fs::remove_dir_all(ws);
    let _ = std::fs::remove_dir_all(data_dir);
}

/// 带时间戳的事件收集 sink（S7 事件序断言的观测面）。
type Timeline = Arc<Mutex<Vec<(Instant, AgentEvent)>>>;

/// 压缩事件时间线（压缩事件断言的观测面）。
type CompactionTimeline = Arc<Mutex<Vec<(Instant, CompactionEvent)>>>;

fn timed_event_collector() -> (EventSink, Timeline) {
    let events: Timeline = Arc::new(Mutex::new(Vec::new()));
    let sink: EventSink = {
        let events = Arc::clone(&events);
        Arc::new(move |event| {
            events.lock().unwrap().push((Instant::now(), event));
        })
    };
    (sink, events)
}

fn timed_compaction_rig() -> (CompactionEmitter, CompactionTimeline) {
    let events: CompactionTimeline = Arc::new(Mutex::new(Vec::new()));
    let emit: CompactionEmitter = {
        let events = Arc::clone(&events);
        Arc::new(move |e: &CompactionEvent| {
            events.lock().unwrap().push((Instant::now(), e.clone()));
        })
    };
    (emit, events)
}

fn noop_persist() -> PersistFn {
    Arc::new(|_p: &PersistedCompaction| String::new())
}

/// 门控点 20K 的策略（真实摘要器），随附压缩事件时间线供断言。
fn strategy_with(
    summarizer: Arc<dyn Compactor>,
    ws: &Path,
) -> (Arc<CompactionStrategy>, CompactionTimeline) {
    let (emit, events) = timed_compaction_rig();
    (
        Arc::new(CompactionStrategy::new(
            CompactionConfig {
                threshold_override: Some(THRESHOLD),
                model: MODEL.into(),
                ..CompactionConfig::default()
            },
            summarizer,
            CancellationToken::new(),
            emit,
            noop_persist(),
            0,
            ws.to_path_buf(),
            None,
            ava_harness::compaction::static_resolver(),
        )),
        events,
    )
}

/// assistant 文本聚合。
fn assistant_text(message: &AgentMessage) -> String {
    match message {
        AgentMessage::Assistant(a) => a
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

// ---------------------------------------------------------------------------
// S6 流韧性
// ---------------------------------------------------------------------------

/// 取证输出：直接 append 落盘（子线程 stdout 块缓冲在 panic 退出时丢失、
/// stderr 经 libtest/PowerShell 路径不可靠，文件写入是确定性通道）。
fn forensics(msg: &str) {
    use std::io::Write as _;
    let path = std::env::temp_dir().join("s6_proxy_forensics.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(
            f,
            "[{:.3}] {}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or_default(),
            msg
        );
    }
}

/// 读取完整 HTTP 请求（头到 `\r\n\r\n` + 按 Content-Length 排空体）。
/// 返回 (含分隔符的原始头, 体)；连接中断返回 None。排空语义同时满足
/// hang_inject 的「先读完整请求再注入」（规避 hyper mid_message
/// early-response 竞速）与转发路径的「网关收满 body 才回响应头」。
fn read_full_request(client: &mut TcpStream) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut head = Vec::new();
    let mut buf = [0u8; 8192];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match client.read(&mut buf) {
            Ok(0) | Err(_) => return None,
            Ok(n) => head.extend_from_slice(&buf[..n]),
        }
    }
    let content_len: usize = String::from_utf8_lossy(&head)
        .to_lowercase()
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0);
    let header_end = head
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map_or(head.len(), |p| p + 4);
    let mut body = head.split_off(header_end);
    while body.len() < content_len {
        match client.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => body.extend_from_slice(&buf[..n]),
        }
    }
    Some((head, body))
}

/// 读上游响应头（到 `\r\n\r\n`；EOF/错误即返回已读部分）。
fn read_response_head(upstream: &mut TcpStream) -> Vec<u8> {
    let mut resp_head = Vec::new();
    let mut rbuf = [0u8; 8192];
    while !resp_head.windows(4).any(|w| w == b"\r\n\r\n") {
        match upstream.read(&mut rbuf) {
            Ok(0) | Err(_) => break,
            Ok(n) => resp_head.extend_from_slice(&rbuf[..n]),
        }
    }
    resp_head
}

/// 响应头注入 `connection: close`（剔除既有 connection 行后重建头块），
/// 迫使 hyper 客户端逐请求新建连接——S7 代理逐请求取证请求体的前提。
fn force_connection_close(head: &[u8]) -> Vec<u8> {
    let head_str = String::from_utf8_lossy(head);
    let kept: Vec<&str> = head_str
        .lines()
        .filter(|l| !l.is_empty() && !l.to_ascii_lowercase().starts_with("connection:"))
        .collect();
    format!("{}\r\nconnection: close\r\n\r\n", kept.join("\r\n")).into_bytes()
}

/// 透明转发 + 请求体取证代理（S7）：逐请求读取完整请求、body 落盘
/// `req_{n}.body`、Host 重写后转发真实网关（含 SSE 响应流）。响应头注入
/// `connection: close` 保证每个 agent-loop 请求独立成连接、独立取证。
fn spawn_tee_proxy(capture_dir: std::path::PathBuf) -> std::net::SocketAddr {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for (i, stream) in listener.incoming().flatten().enumerate() {
            let seq = i + 1;
            let dir = capture_dir.clone();
            std::thread::spawn(move || {
                let mut client = stream;
                let Some((head, body)) = read_full_request(&mut client) else {
                    return;
                };
                let _ = std::fs::write(dir.join(format!("req_{seq}.body")), &body);
                let head = rewrite_host(&String::from_utf8_lossy(&head)).into_bytes();
                let Ok(mut upstream) = TcpStream::connect((UPSTREAM_HOST, 80)) else {
                    return;
                };
                if upstream.write_all(&head).is_err() || upstream.write_all(&body).is_err() {
                    return;
                }
                let _ = upstream.flush();
                let resp_head = force_connection_close(&read_response_head(&mut upstream));
                let _ = client.write_all(&resp_head);
                let _ = client.flush();
                let n = std::io::copy(&mut upstream, &mut client).unwrap_or(0);
                forensics(&format!("S7 转发 u→c {n} 字节"));
            });
        }
    });
    addr
}

/// 本地挂死代理：首连接**先排空请求**（头 + Content-Length 体）后回 200
/// 响应头挂死（不发首字节，客户端首字节超时断开）；后续连接整请求透明转发
/// 真实网关（含 SSE 流式响应）。
///
/// 顺序强制：未读请求先回响应会与客户端请求体发送竞速，hyper 客户端在
/// mid_message 状态收到完整响应会以 `UnexpectedMessage` 报错（early-response
/// 异常路径，`ApiError` 面呈 "error sending request"），偏离目标场景「响应头
/// 已回、SSE 首字节挂死」。真实网关总是先读完请求，此顺序即贴近真实。
fn spawn_hang_proxy() -> std::net::SocketAddr {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let mut first = true;
        for stream in listener.incoming().flatten() {
            if first {
                first = false;
                hang_inject(stream);
                continue;
            }
            std::thread::spawn(move || {
                let mut client = stream;
                // 读全请求（头 + Content-Length 体），重写 Host 后转发上游。
                let Some((head, body)) = read_full_request(&mut client) else {
                    return;
                };
                let content_len = String::from_utf8_lossy(&head)
                    .to_lowercase()
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse::<usize>().ok());
                forensics(&format!(
                    "S6 转发请求头:\n{}",
                    String::from_utf8_lossy(&head)
                ));
                forensics(&format!(
                    "S6 转发 content-length={content_len:?}，body {} 字节",
                    body.len()
                ));
                let head = rewrite_host(&String::from_utf8_lossy(&head)).into_bytes();
                let Ok(mut upstream) = TcpStream::connect((UPSTREAM_HOST, 80)) else {
                    return;
                };
                if upstream.write_all(&head).is_err() || upstream.write_all(&body).is_err() {
                    return;
                }
                let _ = upstream.flush();
                // 取证：读上游响应头（SSE 头会立即到达；400 时含错误体）。
                let resp_head = read_response_head(&mut upstream);
                forensics(&format!(
                    "S6 上游响应头:\n{}",
                    String::from_utf8_lossy(&resp_head)
                ));
                let _ = client.write_all(&resp_head);
                let _ = client.flush();
                let n = std::io::copy(&mut upstream, &mut client).unwrap_or(0);
                forensics(&format!("转发 u→c {n} 字节"));
            });
        }
    });
    addr
}

/// 挂死注入：排空请求（头 + Content-Length 体）→ 回 200 响应头 → 挂死 15s。
/// 触发 IdleTimeoutStream 首字节超时（RetryingEventStream 流级重试判定路径）。
fn hang_inject(mut stream: TcpStream) {
    // 先读完整请求（客户端退出 hyper mid_message 状态）才注入响应，规避
    // early-response 竞速异常（UnexpectedMessage）；真实网关总是先读完请求，
    // 此顺序即贴近真实。
    if read_full_request(&mut stream).is_none() {
        return;
    }
    let _ = stream.write_all(
        b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n",
    );
    let _ = stream.flush();
    std::thread::sleep(Duration::from_secs(15));
}

/// Host 头重写（代理监听地址 → 真实网关）。split_inclusive 逐行保留 `\r\n`
/// 与结尾 `\r\n\r\n` 分隔符原样，仅替换 host 行——任何 lines()+join 归一化
/// 会在 body 前多出/丢失 CRLF（body 起点位移），网关按 Content-Length 读到
/// 污染 JSON 直接 400。
fn rewrite_host(head_block: &str) -> String {
    let mut out = String::with_capacity(head_block.len());
    let mut replaced = false;
    for line in head_block.split_inclusive("\r\n") {
        if !replaced && line.len() > 5 && line.as_bytes()[..5].eq_ignore_ascii_case(b"host:") {
            out.push_str("host: ");
            out.push_str(UPSTREAM_HOST);
            out.push_str("\r\n");
            replaced = true;
        } else {
            out.push_str(line);
        }
    }
    out
}

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达（经本地挂死代理）"]
async fn s6_stream_hang_retry_recovery() {
    std::env::set_var("AVA_FIRST_BYTE_TIMEOUT_MIN_SECS", "5");
    let addr = spawn_hang_proxy();

    // 前置自检（均不消耗挂死注入）：std 同步层 + tokio 异步层 loopback 连通性。
    {
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let probe_addr = probe.local_addr().unwrap();
        let probe_thread = std::thread::spawn(move || {
            let (_s, _keep) = probe.accept().unwrap();
            std::thread::sleep(Duration::from_millis(300));
        });
        match std::net::TcpStream::connect(probe_addr) {
            Ok(_) => println!("S6 自检: std loopback {probe_addr} 连接 OK"),
            Err(e) => println!("S6 自检: std loopback {probe_addr} 连接失败: {e}"),
        }
        probe_thread.join().unwrap();

        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let probe_addr = probe.local_addr().unwrap();
        let probe_thread = std::thread::spawn(move || {
            let (_s, _keep) = probe.accept().unwrap();
            std::thread::sleep(Duration::from_millis(300));
        });
        // 与 chat 请求同 runtime IO 驱动：std OK 而 tokio 失败 ⇒ runtime IO 层
        // 环境问题。
        match tokio::net::TcpStream::connect(probe_addr).await {
            Ok(_) => println!("S6 自检: tokio loopback {probe_addr} 连接 OK"),
            Err(e) => println!("S6 自检: tokio loopback {probe_addr} 连接失败: {e}"),
        }
        probe_thread.join().unwrap();
    }

    run_hang_body(addr).await;
}

/// hang 场景主体（代理地址注入；自检通过后执行）。
async fn run_hang_body(addr: std::net::SocketAddr) {
    let (ws, data_dir) = temp_dirs("s6");
    let store = SessionStore::new(&data_dir, &ws).unwrap();
    let session = Session::start(&store.store_dir, &store.workspace_root).unwrap();
    let sid = session.session_id.clone();
    drop(session);

    let mut out = ava_server::assembly::assemble(
        &assembly_deps(&ws, &data_dir),
        assembly_input_minimal(&ws, &sid),
    )
    .await
    .unwrap();
    out.context.tools.clear();
    // LLM 流指向本地代理：真实客户端栈 → 真实网关，仅传输路径注入挂死。
    out.llm = Arc::new(ava_harness::ProviderLlmStream::new(Arc::new(
        OpenAiClient::new(OpenAiConfig::new(
            format!("http://{addr}/v1"),
            Some(API_KEY.into()),
        )),
    )));

    let (sink, events) = timed_event_collector();
    let started = Instant::now();
    run_agent_loop(
        vec![AgentMessage::user_text(
            "用一句话回答：1+1等于几？不要调用工具。",
        )],
        &mut out.context,
        &out.config,
        &CancellationToken::new(),
        out.llm.clone(),
        sink,
    )
    .await
    .unwrap();
    let elapsed = started.elapsed();
    std::env::remove_var("AVA_FIRST_BYTE_TIMEOUT_MIN_SECS");

    let events = events.lock().unwrap().clone();
    // 诊断先行：事件类型直方图 + 终局消息（断言失败时可见完整过程）。
    let mut histogram: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    for (_, e) in &events {
        let name = match e {
            AgentEvent::AgentStart => "AgentStart",
            AgentEvent::AgentEnd { .. } => "AgentEnd",
            AgentEvent::TurnStart { .. } => "TurnStart",
            AgentEvent::TurnEnd { .. } => "TurnEnd",
            AgentEvent::StepStart { .. } => "StepStart",
            AgentEvent::StepEnd { .. } => "StepEnd",
            AgentEvent::MessageStart { .. } => "MessageStart",
            AgentEvent::MessageUpdate { .. } => "MessageUpdate",
            AgentEvent::MessageEnd { .. } => "MessageEnd",
            AgentEvent::ToolExecutionStart { .. } => "ToolExecStart",
            AgentEvent::ToolExecutionEnd { .. } => "ToolExecEnd",
            AgentEvent::ProviderRetrying { .. } => "ProviderRetrying",
            AgentEvent::ToolExecutionUpdate { .. } => "ToolExecUpdate",
        };
        *histogram.entry(name.to_string()).or_insert(0) += 1;
    }
    let final_reply_diag = events
        .iter()
        .rev()
        .find_map(|(_, e)| match e {
            AgentEvent::MessageEnd { message } => Some(assistant_text(message)),
            _ => None,
        })
        .unwrap_or_default();
    println!(
        "S6 诊断: elapsed={elapsed:?} histogram={histogram:?} reply_len={} reply={final_reply_diag:.200}",
        final_reply_diag.trim().len()
    );
    for (i, (ts, e)) in events.iter().enumerate() {
        let brief = match e {
            AgentEvent::MessageEnd { message } => match message {
                AgentMessage::Assistant(a) => format!(
                    "assistant stop={:?} err={:?} text_len={}",
                    a.stop_reason,
                    a.error_message,
                    a.content
                        .iter()
                        .map(|b| match b {
                            ContentBlock::Text { text } => text.len(),
                            _ => 0,
                        })
                        .sum::<usize>()
                ),
                AgentMessage::User(_) => "user".into(),
                other => format!("{other:?}").chars().take(80).collect(),
            },
            other => format!("{other:?}").chars().take(120).collect(),
        };
        println!(
            "  event[{i}] +{:.3?} {brief}",
            ts.duration_since(events[0].0)
        );
    }
    let retrying = events
        .iter()
        .find_map(|(_, e)| match e {
            AgentEvent::ProviderRetrying {
                attempt,
                max_retries,
                delay_ms,
                reason,
            } => Some((*attempt, *max_retries, *delay_ms, reason.clone())),
            _ => None,
        })
        .expect("挂死注入后应发 ProviderRetrying 事件（流级重试，对齐 dsh llm/retry-started）");
    println!("ProviderRetrying = {retrying:?} elapsed = {elapsed:?}");
    assert!(
        elapsed >= Duration::from_secs(4),
        "首连接挂死应由首字节超时打破（env 5s）：{elapsed:?}"
    );
    // 重试连接透明转发真实网关：任务续跑完成（非 Error/Aborted 终局）。
    let final_reply = events
        .iter()
        .rev()
        .find_map(|(_, e)| match e {
            AgentEvent::MessageEnd { message } => Some(assistant_text(message)),
            _ => None,
        })
        .unwrap_or_default();
    println!("final reply = {final_reply}");
    assert!(!final_reply.trim().is_empty(), "重试后应真实续跑完成");
    assert!(
        events
            .iter()
            .any(|(_, e)| matches!(e, AgentEvent::AgentEnd { .. })),
        "run 应收口 AgentEnd"
    );

    cleanup(&ws, &data_dir);
}

/// 38 步长任务流稳定性：小步快跑 38 次真实请求（无工具、无压缩），断言
/// 全程无空闲超时误杀（零 Error/Aborted、零 ProviderRetrying）、run 全部收口。
#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn s6_long_task_stream_stability() {
    let (ws, data_dir) = temp_dirs("s6long");
    let store = SessionStore::new(&data_dir, &ws).unwrap();
    let session = Session::start(&store.store_dir, &store.workspace_root).unwrap();
    let sid = session.session_id.clone();
    drop(session);

    let mut out = ava_server::assembly::assemble(
        &assembly_deps(&ws, &data_dir),
        assembly_input_minimal(&ws, &sid),
    )
    .await
    .unwrap();
    out.context.tools.clear();

    const STEPS: u32 = 38;
    for step in 1..=STEPS {
        out.context.messages.push(AgentMessage::user_text(format!(
            "长任务步进 {step}/{STEPS}：只回复「步进{step}完成」，不要调用工具。"
        )));
        let (sink, events) = timed_event_collector();
        run_agent_loop_continue(
            &mut out.context,
            &out.config,
            &CancellationToken::new(),
            out.llm.clone(),
            sink,
        )
        .await
        .unwrap();
        let events = events.lock().unwrap().clone();
        // 零误杀判定：任何流级重试、或任何 Error/Aborted 终局都算。
        let killed = events.iter().any(|(_, e)| match e {
            AgentEvent::ProviderRetrying { .. } => true,
            AgentEvent::MessageEnd {
                message: AgentMessage::Assistant(a),
            } => matches!(
                a.stop_reason,
                ava_harness::message::StopReason::Error | ava_harness::message::StopReason::Aborted
            ),
            _ => false,
        });
        assert!(
            !killed,
            "第 {step} 步出现流级超时误杀（Error/Aborted 或重试）：{events:?}"
        );
        assert!(
            events
                .iter()
                .any(|(_, e)| matches!(e, AgentEvent::AgentEnd { .. })),
            "第 {step} 步应收口 AgentEnd"
        );
    }
    println!("38 步长任务全部真实完成，无空闲超时误杀");

    cleanup(&ws, &data_dir);
}

// ---------------------------------------------------------------------------
// S7 循环架构
// ---------------------------------------------------------------------------

/// 测试工具：返回固定大型调研笔记（真实工具执行，内容非模型模拟）。
struct ReadBigNote {
    chars: usize,
}

impl ava_harness::tool::AgentTool for ReadBigNote {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ReadBigNote".into(),
            description: Some("读取一份大型调研笔记全文。".into()),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": []
            }),
        }
    }

    fn execute(
        &self,
        _call: &ava_providers::ToolCall,
        _cancel: &CancellationToken,
        _update: Arc<dyn Fn(ava_harness::tool::ToolPartial) + Send + Sync>,
    ) -> BoxFuture<'_, Result<ava_harness::tool::AgentToolResult, ava_harness::tool::ToolFailure>>
    {
        let text = format!("调研笔记全文：{}", "y".repeat(self.chars));
        Box::pin(async move { Ok(ava_harness::tool::AgentToolResult::text(text)) })
    }
}

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn s7_loop_architecture_event_sequence() {
    let (ws, data_dir) = temp_dirs("s7");
    let store = SessionStore::new(&data_dir, &ws).unwrap();
    let session = Session::start(&store.store_dir, &store.workspace_root).unwrap();
    let sid = session.session_id.clone();
    drop(session);

    let (strategy, compaction_timeline) = strategy_with(
        Arc::new(ProviderSummarizer::new(local_provider(), MODEL)),
        &ws,
    );

    let mut out = ava_server::assembly::assemble(
        &assembly_deps(&ws, &data_dir),
        assembly_input_minimal(&ws, &sid),
    )
    .await
    .unwrap();
    out.context
        .tools
        .push(Arc::new(ReadBigNote { chars: 44_000 }));
    out.config.hooks.transform_context = Some(strategy.hook());

    // LLM 流指向本地取证代理：逐请求落盘请求体（preStep 压缩断言面——
    // 实际发出的请求内容，而非策略内部状态）。
    let capture = std::env::temp_dir().join(format!("ava_acc_tee_s7_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&capture);
    std::fs::create_dir_all(&capture).unwrap();
    let tee_addr = spawn_tee_proxy(capture.clone());
    out.llm = Arc::new(ava_harness::ProviderLlmStream::new(Arc::new(
        OpenAiClient::new(OpenAiConfig::new(
            format!("http://{tee_addr}/v1"),
            Some(API_KEY.into()),
        )),
    )));

    let (sink, timeline) = timed_event_collector();
    run_agent_loop(
        vec![AgentMessage::user_text(
            "调用 ReadBigNote 工具读取调研笔记（path=full），并用一句话总结要点。",
        )],
        &mut out.context,
        &out.config,
        &CancellationToken::new(),
        out.llm.clone(),
        sink,
    )
    .await
    .unwrap();

    let events = timeline.lock().unwrap().clone();
    let compaction = compaction_timeline.lock().unwrap().clone();

    println!("=== S7 事件时间线（{} 条）===", events.len());
    for (ts, event) in &events {
        println!("+{:>8.3?} {event:?}", ts.duration_since(events[0].0));
    }
    println!("=== 压缩事件（{} 条）===", compaction.len());
    for (ts, event) in &compaction {
        println!("+{:>8.3?} {event:?}", ts.duration_since(events[0].0));
    }

    // 模板锚点：AgentStart 首发、AgentEnd 收口。
    assert!(
        matches!(events.first().map(|(_, e)| e), Some(AgentEvent::AgentStart)),
        "AgentStart 应首发"
    );
    assert!(
        matches!(
            events.last().map(|(_, e)| e),
            Some(AgentEvent::AgentEnd { .. })
        ),
        "AgentEnd 应收口"
    );

    // turn → [preStep → step]*（对齐 dsh agent.ts turn/preStep）：单 turn，
    // 一步工具 + 一步收口，StepStart/StepEnd 成对同序。
    let step_starts: Vec<(u32, u32)> = events
        .iter()
        .filter_map(|(_, e)| match e {
            AgentEvent::StepStart { turn, step } => Some((*turn, *step)),
            _ => None,
        })
        .collect();
    assert_eq!(
        step_starts,
        vec![(1, 1), (1, 2)],
        "turn 1 应含两步（工具步 + 收口步）：{step_starts:?}"
    );
    let step_ends: Vec<(u32, u32)> = events
        .iter()
        .filter_map(|(_, e)| match e {
            AgentEvent::StepEnd { turn, step, .. } => Some((*turn, *step)),
            _ => None,
        })
        .collect();
    assert_eq!(
        step_ends,
        vec![(1, 1), (1, 2)],
        "StepEnd 应与 StepStart 成对"
    );

    // 全序：AgentStart < TurnStart < StepStart(1,1) < StepEnd(1,1) < StepStart(1,2)
    //       < StepEnd(1,2) < TurnEnd < AgentEnd。
    let pos = |pred: &dyn Fn(&AgentEvent) -> bool| {
        events
            .iter()
            .position(|(_, e)| pred(e))
            .unwrap_or_else(|| panic!("事件序列缺少里程碑"))
    };
    let p_agent_start = pos(&|e| matches!(e, AgentEvent::AgentStart));
    let p_turn_start = pos(&|e| matches!(e, AgentEvent::TurnStart { .. }));
    let p_step1_start = pos(&|e| matches!(e, AgentEvent::StepStart { step: 1, .. }));
    let p_step1_end = pos(&|e| matches!(e, AgentEvent::StepEnd { step: 1, .. }));
    let p_step2_start = pos(&|e| matches!(e, AgentEvent::StepStart { step: 2, .. }));
    let p_step2_end = pos(&|e| matches!(e, AgentEvent::StepEnd { step: 2, .. }));
    let p_turn_end = pos(&|e| matches!(e, AgentEvent::TurnEnd { .. }));
    let p_agent_end = events.len() - 1;
    assert!(
        p_agent_start < p_turn_start
            && p_turn_start < p_step1_start
            && p_step1_start < p_step1_end
            && p_step1_end < p_step2_start
            && p_step2_start < p_step2_end
            && p_step2_end < p_turn_end
            && p_turn_end < p_agent_end,
        "turn → [preStep → step]* 全序应成立"
    );

    // 步 1 内：assistant 消息 → 工具执行 → 收口；流式增量存在。
    let p_tool_start = pos(
        &|e| matches!(e, AgentEvent::ToolExecutionStart { tool_name, .. } if tool_name == "ReadBigNote"),
    );
    let p_tool_end = pos(&|e| matches!(e, AgentEvent::ToolExecutionEnd { .. }));
    assert!(
        p_step1_start < p_tool_start && p_tool_start < p_tool_end && p_tool_end < p_step1_end,
        "工具执行应落在步 1 内（StepStart 后、StepEnd 前）"
    );
    assert!(
        events
            .iter()
            .any(|(_, e)| matches!(e, AgentEvent::MessageUpdate { .. })),
        "流式增量（MessageUpdate）应存在"
    );
    // 真实 usage：步 1 收口带 assistant 用量。
    let step1_usage = events.iter().find_map(|(_, e)| match e {
        AgentEvent::StepEnd { step: 1, usage, .. } => Some(usage.clone()),
        _ => None,
    });
    assert!(
        step1_usage.as_ref().is_some_and(|u| u.input_tokens > 0),
        "步 1 收口应携带真实 usage：{step1_usage:?}"
    );
    // TurnEnd 收口（新架构轻载荷 turn+reason：收口 assistant 已在 MessageEnd
    // 下发、工具结果经步内 ToolExecutionEnd 落地）。本场景 turn 以文本收口，
    // reason 应为 Completed。
    assert!(
        matches!(
            events
                .iter()
                .find(|(_, e)| matches!(e, AgentEvent::TurnEnd { .. })),
            Some((
                _,
                AgentEvent::TurnEnd {
                    reason: TurnReason::Completed,
                    ..
                }
            ))
        ),
        "TurnEnd 收口 reason 应为 Completed"
    );

    // 大 tool_result 场景压缩发生在 preStep（计划 §7 S7；请求发出前）：
    // E1 prune-first（对齐 dsh compactIfNeeded）对超阈工具结果（44K 字符
    // ≫ PRUNE_THRESHOLD_CHARS 8192）做确定性裁剪（head+marker+tail），裁后
    // 估算回落即入窗——不进摘要管线，无 Started/Finished 事件（「Started
    // 必有终态」对称面：未进管线无事件义务）。断言面 = 实际发出的请求体：
    // step-2 请求应含裁剪标记且无 8K 以上连续原文；step-1 请求压力未越
    // 门控，不应有裁剪标记。
    let bodies: Vec<Vec<u8>> = (1..=bodies_count(&capture))
        .map(|i| std::fs::read(capture.join(format!("req_{i}.body"))).unwrap())
        .collect();
    assert!(
        bodies.len() >= 2,
        "代理应捕获 ≥2 个请求体：{}",
        bodies.len()
    );
    // 请求体是 JSON：marker 的换行以 `\n` 字面量转义存在，trim 取不含
    // 换行的核心段匹配（方括号与文本在 JSON 中原样保留）。
    let marker = ava_harness::compaction::prune::PRUNE_MARKER
        .trim()
        .as_bytes();
    assert!(
        !contains(&bodies[0], marker),
        "step-1 请求不应有裁剪标记（压力未越门控，不裁剪）"
    );
    assert!(
        contains(&bodies[1], marker),
        "step-2 请求应含裁剪标记（大工具结果在 preStep 被裁剪）"
    );
    // 裁剪保留 head 4096 + tail 1024：请求体不应再含 8K 连续原文。
    let y_run = vec![b'y'; 8192];
    assert!(
        !contains(&bodies[1], &y_run),
        "step-2 请求不应含 8K 连续原文（裁剪生效）"
    );
    assert!(
        compaction.is_empty(),
        "prune-first 在 preStep 确定性解决压力，不进摘要管线（无事件）：{compaction:?}"
    );

    let _ = std::fs::remove_dir_all(&capture);
    cleanup(&ws, &data_dir);
}

/// 请求体取证文件计数（`req_{n}.body` 从 1 连续编号）。
fn bodies_count(capture: &Path) -> usize {
    (1..)
        .take_while(|i| capture.join(format!("req_{i}.body")).exists())
        .count()
}

/// 子串包含判定（字节面；body 含任意字节，直接 windows 比对）。
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

// ---------------------------------------------------------------------------
// 共用装配面（acceptance_state_local 同款最小面）
// ---------------------------------------------------------------------------

fn assembly_deps(ws: &Path, data_dir: &Path) -> ava_server::assembly::AssemblyDeps {
    let mut router = ava_server::providers::ProviderRouter::new();
    router.register_openai_route(
        "local",
        MODEL,
        BASE_URL,
        Arc::new(OpenAiClient::new(OpenAiConfig::new(
            BASE_URL,
            Some(API_KEY.into()),
        ))),
    );
    ava_server::assembly::AssemblyDeps {
        data_dir: data_dir.to_path_buf(),
        partition: Arc::new(ava_harness::transcript::UserPartition::public(data_dir)),
        router: Arc::new(std::sync::Mutex::new(router)),
        default_model: format!("local:{MODEL}"),
        mcp: Arc::new(ava_server::mcp::McpManager::new(ws, false)),
        plugins: Arc::new(ava_server::plugins::PluginManager::new(data_dir, ws)),
        extra_tools: Vec::new(),
        creative: None,
        workflow: None,
        orchestration: None,
        comfy: None,
        tts: None,
        subagent_limits: Default::default(),
        completion_delivery: None,
    }
}

fn assembly_input_minimal(ws: &Path, session_id: &str) -> ava_server::assembly::AssemblyInput {
    ava_server::assembly::AssemblyInput {
        workspace_path: ws.to_path_buf(),
        session_id: Some(session_id.to_string()),
        model: None,
        reasoning_effort: None,
        agent_prompt: None,
        subagent: None,
        steering: None,
        scope: ava_server::assembly::AssemblyScope::Session,
        todo_store_path: None,
        todo_event_sink: None,
        turn_probe: None,
        active_tools: None,
        allowed_tools: None,
        excluded_tools: std::collections::HashSet::new(),
        tool_search_mode: ava_server::assembly::ToolSearchMode::Off,
        exec_mode_source: None,
        shell_escalator: None,
    }
}
