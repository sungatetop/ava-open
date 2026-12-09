//! 记忆两阶段流水线（Phase-1 提取 / Phase-2 整合）。
//!
//! 对齐 claude-code 的 memdir 提取与 codex consolidation：run 终态后台 spawn
//! fork-agent（系统提示词见 [`ava_harness::memory::prompt`]，工具面见
//! [`ava_harness::memory::tool::agent_memory_tools`]），记忆写入由工具面自管；编排层只
//! 负责触发、净新增判定（[`ava_harness::memory::scan`] 文件差分）与游标/节流状态推进
//! （`.extract-state.json`，规范见 [`ava_harness::memory::state`]）。
//!
//! 后台任务失败静默（仅 tracing 日志），不阻塞、不干扰主会话——对齐
//! `welcome.rs` 的直连 LLM 模式（`provider::resolve` + `llm_stream`，不走
//! 完整 `assemble`：无需工具注册表/权限/钩子/压缩）。

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use ava_harness::memory::state::{
    consolidate_due, consolidate_threshold, load_state, now_millis, save_state, ExtractState,
    EXTRACT_STATE_FILE,
};
use ava_harness::memory::{MemoryPaths, MemoryStore};
use ava_harness::message::AgentMessage;
use ava_harness::stream::LlmStream;
use ava_harness::transcript::UserPartition;
use ava_harness::{run_agent_loop, AgentContext, LoopConfig};
use tokio_util::sync::CancellationToken;

use crate::assembly::provider;
use crate::providers::{router::ProviderRouter, ModelStore};

/// 提取输入的历史尾部窗口（条数上限，控制 token 成本）。
const EXTRACT_TAIL_MESSAGES: usize = 60;
/// 提取 / 整合 fork-agent 的续轮上限（仅有工具调用的轮次计数）。
const EXTRACT_MAX_TURNS: u32 = 8;
const CONSOLIDATE_MAX_TURNS: u32 = 12;
/// 整合输入 manifest 限额（`MemoryStore::manifest`）。
const MANIFEST_BODY_CHARS: usize = 400;
const MANIFEST_TOTAL_BYTES: usize = 64 * 1024;
/// 提取 agent 的用户指令（历史尾部进 context，此条进 prompts）。
const EXTRACT_INSTRUCTION: &str =
    "Extract memories from the conversation above. Reply NO_UPDATE if nothing is worth saving.";

/// 记忆流水线最近一次运行状态快照（UX 评审 P1-4）：设置页「记忆」卡片读取。
/// 后台任务此前完全静默（仅 tracing 日志），跳过/失败对用户不可见——登录页
/// 卖点承诺「会记住你」，实际未配置模型时静默失效，用户无从得知。
#[derive(Debug, Clone, serde::Serialize)]
pub struct MemoryStatus {
    /// 状态：`idle`（从未运行）/ `no_model`（未配置对话模型跳过）/ `ok`（成功）/
    /// `failed`（运行失败）。
    pub state: String,
    /// 详情：跳过/失败原因或最近一次成功说明。
    pub detail: Option<String>,
    /// 快照时间戳（毫秒）。
    pub updated_at_ms: u64,
    /// 快照所属用户 uid（读取方按当前登录用户过滤）。
    pub uid: String,
}

/// 记忆两阶段流水线：run 终态触发提取与整合 fork-agent，推进 `.extract-state.json`。
/// 记忆库按会话工作区解析（M3 per-workspace），构造期不绑定 store。
#[derive(Clone)]
pub struct MemoryPipeline {
    router: Arc<Mutex<ProviderRouter>>,
    models: Arc<ModelStore>,
    /// per-session 提取在飞标志（CAS 防同会话并发提取）。
    inflight: Arc<Mutex<HashSet<String>>>,
    /// `.extract-state.json` 读改写串行化（纯同步 fs 操作，临界区不跨 await）。
    state_lock: Arc<Mutex<()>>,
    /// 「无默认模型」一次性告警标志（UX D6：默认模型缺失时每轮 run 终态都会
    /// 命中，避免 warn 反复刷屏；Arc 包裹以保留 derive(Clone)）。
    no_model_warned: Arc<AtomicBool>,
    /// 最近一次运行状态快照（UX 评审 P1-4：`GET /v1/memory/status` 读取；
    /// 单槽即可——座位制下单登录用户，读取方按 uid 过滤）。
    last_status: Arc<Mutex<Option<MemoryStatus>>>,
}

impl MemoryPipeline {
    pub fn new(router: Arc<Mutex<ProviderRouter>>, models: Arc<ModelStore>) -> Self {
        Self {
            router,
            models,
            inflight: Arc::new(Mutex::new(HashSet::new())),
            state_lock: Arc::new(Mutex::new(())),
            no_model_warned: Arc::new(AtomicBool::new(false)),
            last_status: Arc::new(Mutex::new(None)),
        }
    }

    /// 记录状态快照（uid 空串的分区视为匿名/测试场景，不记录——端点按 uid
    /// 过滤，匿名快照永远读不到，写了也是脏数据）。
    fn record_status(&self, partition: &UserPartition, state: &str, detail: Option<String>) {
        let Some(uid) = partition.uid().map(str::to_string) else {
            return;
        };
        let snapshot = MemoryStatus {
            state: state.to_string(),
            detail,
            updated_at_ms: now_millis(),
            uid,
        };
        *self
            .last_status
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(snapshot);
    }

    /// 读取当前用户的最近一次流水线状态（无记录返回 `None` → 端点回 idle）。
    pub fn status(&self, uid: &str) -> Option<MemoryStatus> {
        self.last_status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .filter(|s| s.uid == uid)
    }

    /// 按会话工作区解析记忆库（纯路径计算，即用即建）。
    fn store_for(
        &self,
        partition: &UserPartition,
        workspace_path: &Path,
    ) -> Result<MemoryStore, String> {
        MemoryPaths::resolve_in(partition, workspace_path, None)
            .map(MemoryStore::new)
            .map_err(|e| e.to_string())
    }

    /// run 终态入口（fire-and-forget）：同会话已在飞则跳过，否则 spawn 后台
    /// 流水线任务；在飞标志在任务成败两路径统一移除。
    pub(crate) fn on_run_finished(
        &self,
        partition: &UserPartition,
        workspace_path: PathBuf,
        session_id: String,
    ) {
        let inserted = self
            .inflight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(session_id.clone());
        if !inserted {
            tracing::debug!(session_id = %session_id, "memory pipeline: extraction already in flight, skip");
            return;
        }
        let task = self.clone();
        let partition = partition.clone();
        tokio::spawn(async move {
            // panic 兜底：guard Drop 在正常返回与 unwind 两路径统一移除在飞
            // 标志，避免任务 panic 后该会话提取被永久跳过。
            let _guard = InflightGuard {
                inflight: Arc::clone(&task.inflight),
                session_id: session_id.clone(),
            };
            if let Err(e) = task.run(&partition, &workspace_path, &session_id).await {
                tracing::warn!(session_id = %session_id, error = %e, "memory pipeline failed");
                // 失败上浮（UX 评审 P1-4）：后台任务失败不再只有 tracing 日志，
                // 状态快照供设置页「记忆」卡片展示。
                task.record_status(&partition, "failed", Some(e));
            }
        });
    }

    /// 每次运行按当前用户分区读取对话模型，保留全局环境变量兜底。
    fn default_model(&self, partition: &UserPartition) -> String {
        self.models
            .policy_get(partition, "conversation")
            .filter(|model| !model.trim().is_empty())
            .unwrap_or_else(|| std::env::var("AVA_DEFAULT_MODEL").unwrap_or_default())
    }

    /// 流水线主体：按会话 workspace 解析记忆库 → Phase-1 提取 → 状态推进 →
    /// Phase-2 整合节流判定。库解析失败 → warn + skip（后台任务静默语义）。
    async fn run(
        &self,
        partition: &UserPartition,
        workspace_path: &Path,
        session_id: &str,
    ) -> Result<(), String> {
        // UX D6：默认模型缺失（用户分区未配置模型）时 LLM 端口无从解析，
        // 静默跳过整条流水线（后台任务语义，对齐上方库解析失败的 skip），
        // 仅首次命中告警一次，避免每轮 run 终态重复报错刷屏。
        let default_model = self.default_model(partition);
        if default_model.trim().is_empty() {
            if !self.no_model_warned.swap(true, Ordering::Relaxed) {
                tracing::warn!("memory pipeline: no default model configured, memory extraction skipped (set a default model to enable)");
            }
            // 跳过原因上浮（UX 评审 P1-4）：设置页记忆卡内嵌「设置默认模型以启用」引导。
            self.record_status(
                partition,
                "no_model",
                Some("未配置对话模型，记忆提取已跳过".to_string()),
            );
            return Ok(());
        }
        let store = match self.store_for(partition, workspace_path) {
            Ok(store) => store,
            Err(e) => {
                tracing::warn!(session_id = %session_id, error = %e, "memory pipeline: store resolve failed, skip");
                self.record_status(partition, "failed", Some(e));
                return Ok(());
            }
        };
        let entries =
            crate::bridges::history::load_history_entries(partition, workspace_path, session_id)?;
        if entries.is_empty() {
            tracing::debug!(session_id = %session_id, "memory pipeline: empty history, skip");
            self.record_status(partition, "ok", Some("本轮对话暂无可提取的内容".to_string()));
            return Ok(());
        }
        // 增量窗口：有游标且命中 → 严格后缀（只读上次之后的新内容）；否则回退
        // 尾部窗口（首次 / 失配安全侧，多读不漏读）。
        let last_cursor = self.load_session_cursor(&store, session_id);
        let (window, cursor_update) = extract_window(entries, last_cursor.as_deref());

        if window.is_empty() {
            // 游标为链末端：无新内容，不跑 LLM，仅推进时间戳与游标。
            tracing::debug!(session_id = %session_id, "memory pipeline: no new messages since cursor, skip");
            let state = self.advance_state(&store, session_id, false, cursor_update)?;
            self.record_status(partition, "ok", Some("暂无新增对话内容".to_string()));
            return self.maybe_consolidate(&store, &state, &default_model).await;
        }

        // Phase-1：提取（净新增以文件系统差分为准，不解析 NO_UPDATE 文本）。
        let (model, llm) = self.resolve_llm(&default_model)?;
        let has_new = self.extract_with(&store, window, &model, llm).await?;
        let state = self.advance_state(&store, session_id, has_new, cursor_update)?;
        self.record_status(
            partition,
            "ok",
            Some(if has_new {
                "上次提取完成，已保存新的记忆".to_string()
            } else {
                "上次提取完成，无需保存新记忆".to_string()
            }),
        );

        // Phase-2：整合节流判定（快照与重置间其他会话可能推进计数——按快照
        // 判定至多晚一轮触发，best-effort 语义可接受）。
        self.maybe_consolidate(&store, &state, &default_model).await
    }

    /// 读取会话游标（锁外读：同会话提取已被 inflight CAS 串行化，跨会话写
    /// 不触碰本会话条目）。
    fn load_session_cursor(&self, store: &MemoryStore, session_id: &str) -> Option<String> {
        load_state(&state_path(store))
            .sessions
            .get(session_id)
            .and_then(|c| c.cursor.clone())
    }

    /// 解析后台 LLM（对齐 welcome 模式：默认模型，三级回退）。
    fn resolve_llm(&self, default_model: &str) -> Result<(String, Arc<dyn LlmStream>), String> {
        let resolved = provider::resolve(&self.router, None, default_model, None)?;
        let llm = provider::llm_stream(&resolved);
        Ok((resolved.bare_model, llm))
    }

    /// 提取 fork-agent：历史尾部进 context、指令进 prompts；返回是否有净新增
    /// 记忆（前后快照差分）。`llm` 参数为测试注入缝（`ScriptedStream` 驱动
    /// 完整循环；生产路径由 [`Self::resolve_llm`] 产出）。
    async fn extract_with(
        &self,
        store: &MemoryStore,
        tail: Vec<AgentMessage>,
        model: &str,
        llm: Arc<dyn LlmStream>,
    ) -> Result<bool, String> {
        let before = snapshot(store)?;
        let mut context = AgentContext {
            system_prompt: Some(ava_harness::memory::prompt::extract_agent_system()),
            messages: tail,
            tools: ava_harness::memory::tool::agent_memory_tools(store.clone()),
        };
        let prompts = vec![AgentMessage::user_text(EXTRACT_INSTRUCTION)];
        self.run_fork_agent(prompts, &mut context, model, llm, EXTRACT_MAX_TURNS)
            .await?;
        let after = snapshot(store)?;
        let (changed, _) = ava_harness::memory::scan::diff_files(&before, &after);
        Ok(changed > 0)
    }

    /// 状态推进（RMW）：记录提取时间与游标；有净新增则推进整合计数。返回
    /// 更新后的 state 供整合节流判定。
    fn advance_state(
        &self,
        store: &MemoryStore,
        session_id: &str,
        has_new: bool,
        cursor_update: CursorUpdate,
    ) -> Result<ExtractState, String> {
        let _guard = self
            .state_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let path = state_path(store);
        let mut state = load_state(&path);
        let cursor = state.sessions.entry(session_id.to_string()).or_default();
        cursor.updated_at_ms = Some(now_millis());
        match cursor_update {
            CursorUpdate::Keep => {} // 链末无 uuid（旧数据）：保留现值，下轮失配回退尾部窗口。
            CursorUpdate::Advance(uuid) => cursor.cursor = Some(uuid),
        }
        if has_new {
            state.sessions_since_consolidate += 1;
        }
        save_state(&path, &state).map_err(|e| e.to_string())?;
        Ok(state)
    }

    /// Phase-2 整合：`consolidate_due` 到期时跑整合 fork-agent，完成后更新
    /// 整合时间戳并归零计数（二次 RMW）。
    async fn maybe_consolidate(
        &self,
        store: &MemoryStore,
        state: &ExtractState,
        default_model: &str,
    ) -> Result<(), String> {
        let now = now_millis();
        let has_memories = !store.list().map_err(|e| e.to_string())?.is_empty();
        if !consolidate_due(
            state.sessions_since_consolidate,
            state.last_consolidate_ms,
            now,
            consolidate_threshold(),
            has_memories,
        ) {
            return Ok(());
        }
        tracing::info!("memory pipeline: consolidation due, running consolidate agent");
        let (model, llm) = self.resolve_llm(default_model)?;
        self.consolidate_with(store, model, llm, now).await
    }

    /// 整合 fork-agent 执行段（`llm` 为测试注入缝，同 [`Self::extract_with`]）。
    async fn consolidate_with(
        &self,
        store: &MemoryStore,
        model: String,
        llm: Arc<dyn LlmStream>,
        now: u64,
    ) -> Result<(), String> {
        let manifest = store
            .manifest(MANIFEST_BODY_CHARS, MANIFEST_TOTAL_BYTES)
            .map_err(|e| e.to_string())?;
        let mut context = AgentContext {
            system_prompt: Some(ava_harness::memory::prompt::consolidate_agent_system()),
            messages: Vec::new(),
            tools: ava_harness::memory::tool::agent_memory_tools(store.clone()),
        };
        let prompts = vec![AgentMessage::user_text(manifest)];
        self.run_fork_agent(prompts, &mut context, &model, llm, CONSOLIDATE_MAX_TURNS)
            .await?;

        let _guard = self
            .state_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let path = state_path(store);
        let mut latest = load_state(&path);
        latest.last_consolidate_ms = Some(now);
        latest.sessions_since_consolidate = 0;
        save_state(&path, &latest).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 最小 harness 循环：`LoopConfig`（默认面 + 续轮上限）+ no-op 事件汇 +
    /// 免审批工具执行（后台无人值守；`before_tool_call` 钩子为 `None`）。
    async fn run_fork_agent(
        &self,
        prompts: Vec<AgentMessage>,
        context: &mut AgentContext,
        model: &str,
        llm: Arc<dyn LlmStream>,
        max_turns: u32,
    ) -> Result<(), String> {
        let mut config =
            LoopConfig::new(model.to_string(), crate::assembly::basic_convert_to_llm());
        config.max_tool_steps = Some(max_turns);
        let cancel = CancellationToken::new();
        let sink: ava_harness::EventSink = Arc::new(|_| {});
        run_agent_loop(prompts, context, &config, &cancel, llm, sink)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

/// 记忆根文件差分快照（`.extract-state.json` 与主题文件均在根下）。
fn snapshot(store: &MemoryStore) -> Result<BTreeMap<String, u64>, String> {
    ava_harness::memory::scan::snapshot_files(store.root()).map_err(|e| e.to_string())
}

/// `.extract-state.json` 路径（随记忆根天然 per-workspace 隔离）。
fn state_path(store: &MemoryStore) -> PathBuf {
    store.root().join(EXTRACT_STATE_FILE)
}

/// 游标推进语义（避免含义含糊的 `Option` 位置参数）。
#[derive(Debug, PartialEq, Eq)]
enum CursorUpdate {
    /// 保留现有游标（本轮链末条目无 uuid，旧数据）。
    Keep,
    /// 推进到本轮处理窗口的链末端 uuid。
    Advance(String),
}

/// 增量窗口计算（纯函数，供单测）。
///
/// - 有游标且在链中命中 → **严格后缀**（只读上次处理之后的新内容；游标为
///   末条 → 空窗口）；后缀超过 `EXTRACT_TAIL_MESSAGES * 2` 时截断为尾部窗口
///   （服务停机多轮积压的膨胀兜底）。
/// - 无游标（首次）或失配（rewind 分叉 / 压缩重写 / 旧数据）→ 回退尾部
///   `EXTRACT_TAIL_MESSAGES` 条窗口（安全侧：多读不漏读）。
///
/// 返回 `(提取输入消息, 游标推进语义)`；游标恒指向本轮所见的链末端条目
/// （仅提取成功后由 [`MemoryPipeline::advance_state`] 写入，失败不污染状态）。
fn extract_window(
    entries: Vec<crate::bridges::history::HistoryEntry>,
    last_cursor: Option<&str>,
) -> (Vec<AgentMessage>, CursorUpdate) {
    let last_uuid = entries.last().and_then(|e| e.uuid.clone());
    let cursor_update = last_uuid
        .map(CursorUpdate::Advance)
        .unwrap_or(CursorUpdate::Keep);
    // 命中位置的下一条（严格后缀起点）；未命中记为 usize::MAX 走尾部窗口分支。
    let mut skip_from = match last_cursor {
        Some(c) => entries
            .iter()
            .position(|e| e.uuid.as_deref() == Some(c))
            .map_or(usize::MAX, |pos| pos + 1),
        None => usize::MAX,
    };
    if skip_from == usize::MAX || entries.len() - skip_from > EXTRACT_TAIL_MESSAGES * 2 {
        skip_from = entries.len().saturating_sub(EXTRACT_TAIL_MESSAGES);
    }
    (
        entries
            .into_iter()
            .skip(skip_from)
            .map(|e| e.message)
            .collect(),
        cursor_update,
    )
}

/// 在飞标志 RAII 守卫（[`MemoryPipeline::on_run_finished`] 专用）：Drop 时移除
/// 会话标志，unwind 亦覆盖。
struct InflightGuard {
    inflight: Arc<Mutex<HashSet<String>>>,
    session_id: String,
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        self.inflight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.session_id);
    }
}

#[cfg(test)]
#[path = "memory_pipeline_tests.rs"]
mod tests;
