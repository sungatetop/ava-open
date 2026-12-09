//! `memory_pipeline` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::assembly::test_support::ScriptedStream;
use ava_harness::message::{AssistantMessage, StopReason};
use ava_harness::transcript::UserPartition;
use ava_harness::LlmStreamItem;
use ava_providers::ContentBlock;
use serde_json::json;
use serial_test::serial;

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_mem_pipeline_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 独立记忆根（默认解析到临时 `data_dir/projects/<hash(ws)>/memory`，无污染）。
/// 返回的 store 为按 workspace 重新解析的等价实例，供断言与预置使用。
fn pipeline(name: &str) -> (MemoryPipeline, MemoryStore, PathBuf, PathBuf) {
    let data_dir = tmpdir(name);
    let workspace = tmpdir(&format!("{name}_ws"));
    let partition = UserPartition::public(&data_dir);
    let router = Arc::new(Mutex::new(ProviderRouter::new()));
    let models = Arc::new(ModelStore::load(
        &data_dir,
        Arc::new(Mutex::new(
            crate::secrets::SecretStore::new(&data_dir).unwrap(),
        )),
    ));
    models
        .policy_set(&partition, "conversation", "test-provider:test-model")
        .unwrap();
    let pipeline = MemoryPipeline::new(router, models);
    let store = pipeline.store_for(&partition, &workspace).unwrap();
    (pipeline, store, data_dir, workspace)
}

/// 纯文本回复脚本段。
fn text_reply(text: &str) -> Vec<LlmStreamItem> {
    vec![LlmStreamItem::Done(AssistantMessage::text(
        "test-model",
        text,
    ))]
}

/// SaveMemory 工具调用脚本段（`stop_reason = tool_use`）。
fn save_tool_reply(args: serde_json::Value) -> Vec<LlmStreamItem> {
    vec![LlmStreamItem::Done(AssistantMessage {
        content: vec![ContentBlock::ToolUse {
            id: "call-1".into(),
            name: "SaveMemory".into(),
            input: args,
        }],
        stop_reason: StopReason::ToolUse,
        ..AssistantMessage::empty("test-model")
    })]
}

fn state_of(store: &MemoryStore) -> ExtractState {
    load_state(&state_path(store))
}

#[tokio::test]
#[serial]
async fn extraction_without_tool_calls_keeps_counter() {
    let (pipeline, store, _data, _ws) = pipeline("no_tool");
    let llm = Arc::new(ScriptedStream::new(
        Arc::new(Mutex::new(Vec::new())),
        vec![text_reply("NO_UPDATE")],
    ));
    let has_new = pipeline
        .extract_with(
            &store,
            vec![AgentMessage::user_text("hi there")],
            "test-model",
            llm,
        )
        .await
        .unwrap();
    assert!(!has_new);
    let state = pipeline
        .advance_state(&store, "s1", has_new, CursorUpdate::Keep)
        .unwrap();
    assert_eq!(state.sessions_since_consolidate, 0);
    assert!(state.sessions.get("s1").unwrap().updated_at_ms.is_some());
}

#[tokio::test]
#[serial]
async fn extraction_with_save_memory_advances_counter() {
    let (pipeline, store, _data, _ws) = pipeline("save_tool");
    let llm = Arc::new(ScriptedStream::new(
        Arc::new(Mutex::new(Vec::new())),
        vec![
            save_tool_reply(json!({
                "name": "User Role", "type": "user",
                "description": "data scientist", "body": "prefers Rust"
            })),
            text_reply("saved"),
        ],
    ));
    let has_new = pipeline
        .extract_with(
            &store,
            vec![AgentMessage::user_text("hi there")],
            "test-model",
            llm,
        )
        .await
        .unwrap();
    assert!(has_new, "SaveMemory 落盘即净新增");
    let state = pipeline
        .advance_state(
            &store,
            "s1",
            has_new,
            CursorUpdate::Advance("u-last".into()),
        )
        .unwrap();
    assert_eq!(state.sessions_since_consolidate, 1);
    // 记忆文件与索引确实落盘（工具面自管，落点为会话 workspace 对应库）。
    assert!(store.load("user-role.md").unwrap().is_some());
    assert!(store.entrypoint().unwrap().contains("user-role.md"));
}

#[tokio::test]
#[serial]
async fn consolidation_runs_when_due_and_resets_counter() {
    let (pipeline, store, _data, _ws) = pipeline("consolidate");
    // 既有记忆 → manifest 非空；计数由测试预置（提取段已由前两个用例覆盖）。
    store
        .save(
            "Old Note",
            ava_harness::memory::MemoryType::Project,
            "stale",
            "outdated body",
        )
        .unwrap();

    let llm = Arc::new(ScriptedStream::new(
        Arc::new(Mutex::new(Vec::new())),
        vec![text_reply("DONE")],
    ));
    pipeline
        .consolidate_with(&store, "test-model".into(), llm, now_millis())
        .await
        .unwrap();

    let latest = state_of(&store);
    assert!(latest.last_consolidate_ms.is_some());
    assert_eq!(latest.sessions_since_consolidate, 0);
}

#[tokio::test]
#[serial]
async fn consolidation_skipped_when_not_due() {
    let (pipeline, store, _data, _ws) = pipeline("not_due");
    let state = ExtractState::default();
    // 未到期（计数 0、无历史整合、无记忆）→ 不触达 llm，直接返回。
    pipeline
        .maybe_consolidate(&store, &state, "test-provider:test-model")
        .await
        .unwrap();
    assert!(state_of(&store).last_consolidate_ms.is_none());
}

#[tokio::test]
#[serial]
async fn run_skips_when_history_missing() {
    let (pipeline, store, data, workspace) = pipeline("empty");
    // 空路由（无 Provider）+ 无会话 transcript → 历史为空直接跳过，
    // 不会走到 provider 解析；state 文件不产生。
    pipeline
        .run(&UserPartition::public(&data), &workspace, "no-such-session")
        .await
        .unwrap();
    assert!(!state_path(&store).exists());
}

/// UX D6：默认模型为空（用户分区未配置模型）时 run 静默跳过——
/// 守卫短路返回 Ok 且首次告警标志置位（无守卫时该标志永不置位）。
#[tokio::test]
#[serial]
async fn run_skips_when_default_model_empty() {
    let data_dir = tmpdir("d6_no_model");
    let workspace = tmpdir("d6_no_model_ws");
    let router = Arc::new(Mutex::new(ProviderRouter::new()));
    let models = Arc::new(ModelStore::load(
        &data_dir,
        Arc::new(Mutex::new(
            crate::secrets::SecretStore::new(&data_dir).unwrap(),
        )),
    ));
    let pipeline = MemoryPipeline::new(router, models);
    pipeline
        .run(&UserPartition::public(&data_dir), &workspace, "s-d6")
        .await
        .unwrap();
    assert!(pipeline
        .no_model_warned
        .load(std::sync::atomic::Ordering::Relaxed));
}

#[test]
#[serial]
fn default_model_reads_partition_policy_after_construction() {
    let data_dir = tmpdir("late_default_model");
    let partition = UserPartition::public(&data_dir);
    let models = Arc::new(ModelStore::load(
        &data_dir,
        Arc::new(Mutex::new(
            crate::secrets::SecretStore::new(&data_dir).unwrap(),
        )),
    ));
    let pipeline = MemoryPipeline::new(
        Arc::new(Mutex::new(ProviderRouter::new())),
        Arc::clone(&models),
    );

    // 流水线构造后才配置默认模型，下次运行必须读取到当前分区的新策略。
    models
        .policy_set(&partition, "conversation", "test-provider:late-model")
        .unwrap();
    assert_eq!(
        pipeline.default_model(&partition),
        "test-provider:late-model"
    );
}

#[test]
#[serial]
fn store_for_resolves_per_workspace() {
    let (pipeline, store_a, _data, _ws_a) = pipeline("store_for");
    let ws_b = tmpdir("store_for_ws_b");
    let store_b = pipeline
        .store_for(&UserPartition::public(&_data), &ws_b)
        .unwrap();
    // 不同 workspace → 不同记忆根与提取状态路径（per-workspace 隔离）。
    assert_ne!(store_a.root(), store_b.root());
    assert_ne!(state_path(&store_a), state_path(&store_b));
    assert!(store_a.root().starts_with(_data.join("projects")));
}

/// stream() 调用即 panic 的流（驱动 unwind 失败路径）。
struct PanicStream;

impl ava_harness::LlmStream for PanicStream {
    fn stream(
        &self,
        _ctx: &ava_harness::LlmRequestContext,
    ) -> futures_util::future::BoxFuture<'_, ava_harness::LlmEventStream> {
        panic!("simulated llm failure");
    }
}

#[test]
#[serial]
fn inflight_guard_releases_on_normal_drop() {
    let (pipeline, _store, _data, _ws) = pipeline("guard_normal");
    let inflight = Arc::clone(&pipeline.inflight);
    inflight
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert("s1".into());
    {
        let _guard = InflightGuard {
            inflight: Arc::clone(&inflight),
            session_id: "s1".into(),
        };
        assert!(inflight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains("s1"));
    }
    assert!(!inflight
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains("s1"));
}

#[test]
#[serial]
fn inflight_released_after_panic() {
    let (pipeline, _store, _data, _ws) = pipeline("guard_panic");
    let inflight = Arc::clone(&pipeline.inflight);
    inflight
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert("s1".into());
    // 模拟 spawn 任务 unwind：guard 随 panic 栈展开 Drop，标志必须释放。
    let guard = InflightGuard {
        inflight: Arc::clone(&inflight),
        session_id: "s1".into(),
    };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _g = guard;
        panic!("simulated pipeline panic");
    }));
    assert!(result.is_err());
    assert!(
        !inflight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains("s1"),
        "panic unwind 后在飞标志应已释放"
    );
}

#[tokio::test]
#[serial]
async fn extraction_failure_keeps_state_untouched() {
    use futures_util::FutureExt;
    let (pipeline, store, _data, _ws) = pipeline("failure");
    let fut = pipeline.extract_with(
        &store,
        vec![AgentMessage::user_text("hi there")],
        "test-model",
        Arc::new(PanicStream),
    );
    let result = std::panic::AssertUnwindSafe(fut).catch_unwind().await;
    assert!(result.is_err(), "llm panic 应上抛");
    // 失败路径不触碰状态：下次 run 自然重试（幂等，文件差分保证不重复计数）。
    assert!(!state_path(&store).exists(), "失败不得写入状态文件");
}

// =========================================================================
// M1：游标增量窗口（extract_window 纯函数 + advance_state 游标写入）
// =========================================================================

/// uuid 配对条目构造（窗口纯函数测试用）。
fn entry_with_uuid(uuid: Option<&str>, text: &str) -> crate::bridges::history::HistoryEntry {
    crate::bridges::history::HistoryEntry {
        uuid: uuid.map(str::to_string),
        message: AgentMessage::user_text(text),
    }
}

/// 窗口消息的首条文本（`AgentMessage::user_text` 构造）。
fn first_user_text(window: &[AgentMessage]) -> String {
    let Some(AgentMessage::User(u)) = window.first() else {
        return String::new();
    };
    match &u.content[0] {
        ava_providers::InputContentBlock::Text { text } => text.clone(),
        _ => String::new(),
    }
}

#[test]
#[serial]
fn extract_window_first_run_uses_tail_window() {
    // 65 条：无游标（首次）→ 尾部 60 条（m5..m64）。
    let entries: Vec<_> = (0..65)
        .map(|i| entry_with_uuid(Some(&format!("u{i}")), &format!("m{i}")))
        .collect();
    let (window, update) = extract_window(entries, None);
    assert_eq!(window.len(), EXTRACT_TAIL_MESSAGES);
    assert_eq!(first_user_text(&window), "m5");
    assert_eq!(update, CursorUpdate::Advance("u64".into()));
}

#[test]
#[serial]
fn extract_window_uses_cursor_suffix() {
    let entries: Vec<_> = (0..10)
        .map(|i| entry_with_uuid(Some(&format!("u{i}")), &format!("m{i}")))
        .collect();
    let (window, update) = extract_window(entries, Some("u5"));
    let texts: Vec<String> = window
        .iter()
        .filter_map(|m| match m {
            AgentMessage::User(u) => match &u.content[0] {
                ava_providers::InputContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        texts,
        vec!["m6", "m7", "m8", "m9"],
        "严格后缀：游标之后的新内容"
    );
    assert_eq!(update, CursorUpdate::Advance("u9".into()));
}

#[test]
#[serial]
fn extract_window_cursor_miss_falls_back_to_tail() {
    // 失配（rewind 分叉 / 压缩重写）→ 回退尾部窗口，多读不漏读。
    let entries: Vec<_> = (0..70)
        .map(|i| entry_with_uuid(Some(&format!("u{i}")), &format!("m{i}")))
        .collect();
    let (window, _) = extract_window(entries, Some("u-gone"));
    assert_eq!(window.len(), EXTRACT_TAIL_MESSAGES);
    assert_eq!(first_user_text(&window), "m10");
}

#[test]
#[serial]
fn extract_window_empty_suffix_yields_empty() {
    // 游标为链末条 → 空窗口（run() 据此跳过 LLM，仅推进状态）。
    let entries: Vec<_> = (0..3)
        .map(|i| entry_with_uuid(Some(&format!("u{i}")), &format!("m{i}")))
        .collect();
    let (window, update) = extract_window(entries, Some("u2"));
    assert!(window.is_empty());
    assert_eq!(update, CursorUpdate::Advance("u2".into()));
}

#[test]
#[serial]
fn extract_window_huge_suffix_truncated_to_tail() {
    // 游标命中但后缀超长（停机多轮积压）→ 截断为尾部 60，防窗口膨胀。
    let entries: Vec<_> = (0..200)
        .map(|i| entry_with_uuid(Some(&format!("u{i}")), &format!("m{i}")))
        .collect();
    let (window, _) = extract_window(entries, Some("u0"));
    assert_eq!(window.len(), EXTRACT_TAIL_MESSAGES);
    assert_eq!(first_user_text(&window), "m140");
}

#[test]
#[serial]
fn advance_state_writes_cursor() {
    let (pipeline, store, _data, _ws) = pipeline("cursor_write");
    pipeline
        .advance_state(&store, "s1", false, CursorUpdate::Advance("u-x".into()))
        .unwrap();
    assert_eq!(
        state_of(&store).sessions["s1"].cursor.as_deref(),
        Some("u-x")
    );
    // Keep 保留现值（链末无 uuid 的旧数据场景）。
    pipeline
        .advance_state(&store, "s1", true, CursorUpdate::Keep)
        .unwrap();
    assert_eq!(
        state_of(&store).sessions["s1"].cursor.as_deref(),
        Some("u-x")
    );
    assert_eq!(state_of(&store).sessions_since_consolidate, 1);
}
