#![allow(deprecated)]
//! `reminders` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use serial_test::serial;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::sync::Mutex;

use super::{
    context_source, goal_source, instructions_source, memory_source, plan_source, reminder_bus,
    runtime_context_slots, skills_source, swarm_source, todo_source, ReminderBusInputs,
    RuntimeContextInputs,
};

use crate::assembly::MemoryInjectionLimits;
use crate::sessions::{ApprovalTier, SessionModeState, WorkflowState};
use ava_harness::transcript::UserPartition;
use ava_harness::ReminderKind;

fn set_plan(state: &SessionModeState, plan: bool) {
    state.set_workflow(if plan {
        WorkflowState::Plan
    } else {
        WorkflowState::Normal
    });
}

/// 临时目录（进程内隔离，测试结束清理）。
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!("ava_reminders_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn bodies(messages: &[ava_harness::AgentMessage]) -> Vec<String> {
    messages
        .iter()
        .filter_map(|m| match m {
            ava_harness::AgentMessage::User(user) => match &user.content[0] {
                ava_providers::InputContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

#[tokio::test]
#[serial]
async fn goal_source_emits_active_goal_block() {
    let tmp = TempDir::new("goal");
    let store = ava_harness::transcript::goal::GoalStore::new_in(
        &UserPartition::public(&tmp.0),
        &tmp.0,
        Some("s1"),
    );
    ava_harness::transcript::goal_service::create_goal(&store, "ship the feature", 4, None).unwrap();

    let source = goal_source(UserPartition::public(&tmp.0), tmp.0.clone(), "s1".into());
    let body = source().await.expect("有 goal 应产出快照");
    assert!(body.contains("<active-goal"));
    assert!(body.contains("ship the feature"));

    // 无 goal：None（slot 投影静默或 CLEARED）。
    let empty = goal_source(UserPartition::public(&tmp.0), tmp.0.clone(), "s2".into());
    assert!(empty().await.is_none());
}

#[tokio::test]
#[serial]
async fn plan_source_emits_only_on_transitions() {
    let state = Arc::new(SessionModeState::new(ApprovalTier::Auto));
    let source = plan_source(Arc::clone(&state));

    // 静止基线：首次 poll 静默。
    assert!(source().await.is_empty());

    // 激活沿：规划指令全文。
    set_plan(&state, true);
    let out = source().await;
    assert_eq!(out.len(), 1);
    assert!(out[0].body.contains("Plan mode is active"));

    // 静止期（plan 保持）：不产出。
    assert!(source().await.is_empty());

    // 解除沿：解除通知。
    set_plan(&state, false);
    let out = source().await;
    assert_eq!(out.len(), 1);
    assert!(out[0].body.contains("no longer active"));

    // 再激活：digest 唯一，不被总线 seen 去重（激活文案重现）。
    set_plan(&state, true);
    let out = source().await;
    assert_eq!(out.len(), 1);
    assert!(out[0].body.contains("Plan mode is active"));
}

#[tokio::test]
#[serial]
async fn swarm_source_follows_toggle() {
    let enabled = Arc::new(Mutex::new(false));
    let source = swarm_source(Arc::clone(&enabled));

    assert!(source().await.is_empty());

    *enabled.lock().unwrap() = true;
    let out = source().await;
    assert_eq!(out.len(), 1);
    assert!(out[0].body.contains("Swarm mode is now enabled"));
    assert!(source().await.is_empty());

    // 解除 → 再激活：两沿均产出（digest 唯一化保证再激活可见）。
    *enabled.lock().unwrap() = false;
    assert_eq!(source().await.len(), 1);
    *enabled.lock().unwrap() = true;
    let out = source().await;
    assert_eq!(out.len(), 1);
    assert!(out[0].body.contains("Swarm mode is now enabled"));
}

#[tokio::test]
#[serial]
async fn todo_source_snapshots_store_file() {
    let tmp = TempDir::new("todo");
    let path = tmp.0.join("todos.json");

    // 文件缺失：None。
    let source = todo_source(Some(path.clone()));
    assert!(source().await.is_none());

    // 写入清单：渲染状态行。
    let items = r#"[
        {"content": "wire the bus", "activeForm": "wiring the bus", "status": "in_progress"},
        {"content": "write tests", "activeForm": "writing tests", "status": "pending"},
        {"content": "commit", "activeForm": "committing", "status": "completed"}
    ]"#;
    std::fs::write(&path, items).unwrap();
    let body = source().await.expect("有清单应产出快照");
    assert!(body.contains("- [ ] wiring the bus"));
    assert!(body.contains("- [ ] writing tests"));
    assert!(body.contains("- [x] commit"));

    // 无 store 路径：None。
    let none = todo_source(None);
    assert!(none().await.is_none());
}

#[tokio::test]
#[serial]
async fn bus_assembly_drains_swarm_activation() {
    let tmp = TempDir::new("bus");
    let mode_state = Arc::new(SessionModeState::new(ApprovalTier::Auto));
    let swarm = Arc::new(Mutex::new(false));
    let bus = reminder_bus(ReminderBusInputs {
        data_dir: tmp.0.clone(),
        workspace: tmp.0.clone(),
        mode_state,
        swarm_enabled: swarm.clone(),
        context: None,
        on_first_baseline: None,
    });

    // 空闲态：无 swarm 产出（instructions 基线可能因上游目录存在指令文件而出现，
    // 与本测试无关，故按内容过滤而非断言整体为空）。
    assert!(bodies(&bus.drain().await)
        .iter()
        .all(|b| !b.contains("Swarm mode")));

    // swarm 激活：产出框架包裹的 meta 消息。
    *swarm.lock().unwrap() = true;
    let out = bus.drain().await;
    let texts = bodies(&out);
    let swarm_msgs: Vec<&String> = texts.iter().filter(|b| b.contains("Swarm mode")).collect();
    assert_eq!(swarm_msgs.len(), 1);
    assert!(swarm_msgs[0].starts_with("<system-reminder>"));

    // 再 drain：全量去重为空（边沿已消费，基线 digest 稳定）。
    assert!(bus.drain().await.is_empty());
}

#[tokio::test]
#[serial]
async fn instructions_source_baselines_then_replaces_on_change() {
    let tmp = TempDir::new("instr");
    let data_dir = tmp.0.clone();
    let ws = tmp.0.join("ws");
    std::fs::create_dir_all(&ws).unwrap();

    // 无指令文件：空产出（首轮空快照）。
    let source = instructions_source(data_dir, ws.clone(), None);
    assert!(source().await.is_empty());

    // 写入工作区 AGENTS.md：新增 → 全量基线注入。
    std::fs::write(ws.join("AGENTS.md"), "always say hello").unwrap();
    let out = source().await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].kind, ReminderKind::Instructions);
    assert!(out[0].body.contains("always say hello"));

    // 内容不变：无变化不产出（对账去重前移至 source）。
    assert!(source().await.is_empty());

    // 修改文件：replace 通知——仅该文件新内容（不含旧内容、不含整链重灌）。
    std::fs::write(ws.join("AGENTS.md"), "always say goodbye").unwrap();
    let out = source().await;
    assert_eq!(out.len(), 1);
    assert!(out[0].body.contains("Updated instructions from: AGENTS.md"));
    assert!(out[0].body.contains("always say goodbye"));
    assert!(!out[0].body.contains("always say hello"));

    // 再 poll：无变化不产出。
    assert!(source().await.is_empty());
}

#[tokio::test]
#[serial]
async fn instructions_source_reconciles_per_file() {
    let tmp = TempDir::new("instr_recon");
    let ws = tmp.0.join("ws");
    std::fs::create_dir_all(ws.join(".ava").join("rules")).unwrap();
    std::fs::write(ws.join("AGENTS.md"), "root rule v1").unwrap();
    std::fs::write(
        ws.join(".ava").join("rules").join("be.md"),
        "backend rule v1",
    )
    .unwrap();

    // 双文件基线。
    let source = instructions_source(tmp.0.clone(), ws.clone(), None);
    let baseline = source().await;
    assert_eq!(baseline.len(), 1);
    assert!(baseline[0].body.contains("root rule v1"));
    assert!(baseline[0].body.contains("backend rule v1"));

    // 只改 .ava/rules/be.md：仅产生该文件的通知（验收——链中一个文件变更不重灌整链）。
    std::fs::write(
        ws.join(".ava").join("rules").join("be.md"),
        "backend rule v2",
    )
    .unwrap();
    let out = source().await;
    assert_eq!(out.len(), 1);
    assert!(out[0]
        .body
        .contains("Updated instructions from: .ava/rules/be.md"));
    assert!(out[0].body.contains("backend rule v2"));
    assert!(!out[0].body.contains("root rule"));

    // 删除 AGENTS.md：remove 通知（验收）。
    std::fs::remove_file(ws.join("AGENTS.md")).unwrap();
    let out = source().await;
    assert_eq!(out.len(), 1);
    assert!(out[0].body.contains("Instructions removed: AGENTS.md"));
    assert!(out[0].body.contains("no longer apply"));

    // 新增文件：全量基线回退（含全部当前内容）。
    std::fs::write(ws.join("AGENTS.md"), "root rule v2").unwrap();
    let out = source().await;
    assert_eq!(out.len(), 1);
    assert!(out[0].body.contains("Project conventions:"));
    assert!(out[0].body.contains("root rule v2"));
    assert!(out[0].body.contains("backend rule v2"));
}

#[tokio::test]
#[serial]
async fn bus_reinjects_instructions_on_content_change() {
    let tmp = TempDir::new("bus_instr");
    let ws = tmp.0.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let bus = reminder_bus(ReminderBusInputs {
        data_dir: tmp.0.clone(),
        workspace: ws.clone(),
        mode_state: Arc::new(SessionModeState::new(ApprovalTier::Auto)),
        swarm_enabled: Arc::new(Mutex::new(false)),
        context: None,
        on_first_baseline: None,
    });

    // 基线：写 AGENTS.md 后首轮 drain 注入一次。
    std::fs::write(ws.join("AGENTS.md"), "rule v1").unwrap();
    assert!(bodies(&bus.drain().await)
        .iter()
        .any(|b| b.contains("rule v1")));

    // 内容不变：去重为空（基线对账——路径 + digest 未变绝不重复注入）。
    assert!(bus.drain().await.is_empty());

    // 文件变更：新 digest → 再次注入（刷新对账）。
    std::fs::write(ws.join("AGENTS.md"), "rule v2").unwrap();
    assert!(bodies(&bus.drain().await)
        .iter()
        .any(|b| b.contains("rule v2")));

    // 稳定后不再重复。
    assert!(bus.drain().await.is_empty());
}

#[tokio::test]
#[serial]
async fn memory_source_snapshots_index_entries() {
    let tmp = TempDir::new("memory");
    let ws = ava_harness::transcript::canonical_workspace_root(&tmp.0);
    let paths = ava_harness::memory::MemoryPaths::resolve(&tmp.0, &ws, None).unwrap();
    let store = ava_harness::memory::MemoryStore::new(paths);

    // 空库：None。
    let source = memory_source(vec![store.clone()], MemoryInjectionLimits::default());
    assert!(source().await.is_none());

    // 落一条记忆（save 自动维护 MEMORY.md 索引行）：产出索引行快照。
    store
        .save(
            "User Language",
            ava_harness::memory::MemoryType::User,
            "communicates in Chinese",
            "body",
        )
        .unwrap();
    let body = source().await.expect("有索引应产出快照");
    assert!(body.contains("- [User Language](user-language.md) — communicates in Chinese"));

    // 双预算截断：条目数上限 1 时第二条不渲染。
    store
        .save(
            "User Role",
            ava_harness::memory::MemoryType::User,
            "user is a data scientist",
            "body",
        )
        .unwrap();
    let limited = memory_source(
        vec![store],
        MemoryInjectionLimits {
            max_entries: 1,
            max_bytes: 4096,
        },
    );
    let body = limited().await.expect("限额内仍有索引");
    assert_eq!(body.matches("- [").count(), 1);
}

#[tokio::test]
#[serial]
async fn memory_source_merges_stores_with_global_priority() {
    let tmp = TempDir::new("memory-merge");
    // 全局库（`<data_dir>/memory/`）与项目级库各落一条记忆。
    let global_paths = ava_harness::memory::MemoryPaths::global(&tmp.0).unwrap();
    let global = ava_harness::memory::MemoryStore::new(global_paths);
    global
        .save(
            "Global Preference",
            ava_harness::memory::MemoryType::User,
            "prefers dark theme",
            "body",
        )
        .unwrap();
    let ws = ava_harness::transcript::canonical_workspace_root(&tmp.0);
    let project_paths = ava_harness::memory::MemoryPaths::resolve(&tmp.0, &ws, None).unwrap();
    let project = ava_harness::memory::MemoryStore::new(project_paths);
    project
        .save(
            "Project Freeze",
            ava_harness::memory::MemoryType::Project,
            "release freeze on friday",
            "body",
        )
        .unwrap();

    // store 序即优先级序：全局行在前。
    let source = memory_source(
        vec![global, project],
        MemoryInjectionLimits {
            max_entries: 10,
            max_bytes: 4096,
        },
    );
    let body = source().await.expect("两库各有索引应产出快照");
    let global_pos = body.find("- [Global Preference]").expect("全局行应注入");
    let project_pos = body.find("- [Project Freeze]").expect("项目行应注入");
    assert!(global_pos < project_pos, "全局行应排在项目行之前");

    // 条目数预算 1：只渲染全局行（优先占预算）。
    let limited = memory_source(
        vec![
            ava_harness::memory::MemoryStore::new(
                ava_harness::memory::MemoryPaths::global(&tmp.0).unwrap(),
            ),
            ava_harness::memory::MemoryStore::new(
                ava_harness::memory::MemoryPaths::resolve(&tmp.0, &ws, None).unwrap(),
            ),
        ],
        MemoryInjectionLimits {
            max_entries: 1,
            max_bytes: 4096,
        },
    );
    let body = limited().await.expect("限额内仍有全局索引");
    assert!(body.contains("- [Global Preference]"));
    assert!(!body.contains("- [Project Freeze]"));
}

#[tokio::test]
#[serial]
async fn skills_source_emits_catalog_text() {
    // 未装配回调：None。
    let none = skills_source(None);
    assert!(none().await.is_none());

    // 回调返回空文本：None（不产生噪声）。
    let empty: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>> =
        Some(Arc::new(|| Some(String::new())));
    let empty = skills_source(empty);
    assert!(empty().await.is_none());

    // 目录非空：产出快照。
    let catalog: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>> =
        Some(Arc::new(|| Some("- pdf: PDF processing".to_string())));
    let catalog = skills_source(catalog);
    let body = catalog().await.expect("非空目录应产出快照");
    assert!(body.contains("pdf"));
}

/// 占用槽样本（used_tokens > 0 以通过诚实渲染过滤；percent 即断言主体）。
fn usage(percent: u32) -> crate::session_run::ContextUsage {
    crate::session_run::ContextUsage {
        used_tokens: 1_000,
        max_tokens: 100_000,
        used_percent: percent,
    }
}

#[tokio::test]
#[serial]
async fn context_source_emits_only_reached_highest_level() {
    // 可变单元格模拟 measure 实时测量返回值（F 单一出口闭包形态）。
    let cell: Arc<Mutex<Option<crate::session_run::ContextUsage>>> = Arc::new(Mutex::new(None));
    let measure_cell = Arc::clone(&cell);
    let measure: ava_harness::compaction::MeasureFn =
        Arc::new(move || *measure_cell.lock().unwrap());
    let source = context_source(measure, Arc::new(|| 0));

    // 无实测基线：空产出（诚实渲染）。
    assert!(source().await.is_empty());

    // 零基线：空产出。
    *cell.lock().unwrap() = Some(usage(0));
    assert!(source().await.is_empty());

    // 未达阈值：空产出。
    *cell.lock().unwrap() = Some(usage(50));
    assert!(source().await.is_empty());

    // 达 70 档：低档文案。
    *cell.lock().unwrap() = Some(usage(72));
    let out = source().await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].kind, ReminderKind::Context);
    assert!(out[0].body.contains("reached 72%"));
    assert!(out[0].body.contains("Wrap up loose ends"));

    // 达 85 档：只报最高档（换窗指引）。
    *cell.lock().unwrap() = Some(usage(90));
    let out = source().await;
    assert_eq!(out.len(), 1);
    assert!(out[0].body.contains("NewContext"));
    assert!(!out[0].body.contains("Wrap up loose ends"));
}

#[tokio::test]
#[serial]
async fn context_source_digest_rearms_on_generation_bump() {
    let measure: ava_harness::compaction::MeasureFn = Arc::new(|| Some(usage(80)));
    let generation = Arc::new(AtomicU32::new(0));
    let gen = Arc::clone(&generation);
    let source = context_source(measure, Arc::new(move || gen.load(Ordering::Relaxed)));

    // 初次产出：digest = "{代数}:{档位}"。
    let out = source().await;
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].digest.as_deref(), Some("0:70"));

    // 代数推进（压缩/切换提交后）：digest 变化 → 同档重武装。
    generation.store(1, Ordering::Relaxed);
    let out = source().await;
    assert_eq!(out[0].digest.as_deref(), Some("1:70"));
}

#[tokio::test]
#[serial]
async fn slots_assembly_projects_goal_snapshot() {
    let tmp = TempDir::new("slots");
    let store = ava_harness::transcript::goal::GoalStore::new_in(
        &UserPartition::public(&tmp.0),
        &tmp.0,
        Some("s1"),
    );
    ava_harness::transcript::goal_service::create_goal(&store, "ship it", 4, None).unwrap();
    let projector = runtime_context_slots(RuntimeContextInputs {
        partition: UserPartition::public(&tmp.0),
        workspace: tmp.0.clone(),
        session_id: "s1".into(),
        todo_store_path: None,
        skill_catalog: None,
        memory: None,
    });

    // 首轮：goal 快照产出 slot 包裹的 meta 消息（`<system-reminder slot="goal">`）。
    let out = projector.drain(0).await;
    let texts = bodies(&out);
    assert_eq!(texts.len(), 1);
    assert!(texts[0].starts_with("<system-reminder slot=\"goal\">"));
    assert!(texts[0].contains("ship it"));

    // 内容不变：去重为空（同 slot 节点不重复追加）。
    assert!(projector.drain(1).await.is_empty());
}
