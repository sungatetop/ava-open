//! 工作流业务服务：启动 / 终止 / 断点恢复 / 查询 / 命名工作流扫描 + 事件广播。
//!
//! 职责（设计文档 §10）：
//! - `launch`：校验程序 → 构造子智能体宿主（`SessionService::workflow_subagent_host`）→
//!   装配 `WorkflowPorts`（adapter + 事件泵 + FileJournalStore）→ 后台 `run_program`；
//! - `kill`：run 级 `CancellationToken` 取消（引擎传导派生令牌到在跑子智能体）；
//! - `resume`：读 run 目录的程序快照，以同 run_id 重跑（journal 重放已完成调用）；
//! - 查询：内存运行表优先，未命中回退磁盘 `state.json` 水合；
//! - 命名工作流：扫描 `<workspace>/.ava/workflows/*.json`（§4.4，随仓库共享）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde::Serialize;
use serde_json::Value;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use ava_workflow::{
    run_program, EventSink, FileJournalStore, RunOptions, WorkflowEvent, WorkflowPorts,
    WorkflowProgram,
};

use crate::sessions::SessionService;

use super::adapter::HostAgentRunner;
use super::state::{apply_event, RunState};
use super::store::RunStore;

/// 保留的 run 目录上限（GC）。
const KEEP_MAX_RUNS: usize = 50;

/// 工作流服务。
pub struct WorkflowService {
    data_dir: PathBuf,
    /// 当前座位槽：请求期分区解析按座位（未登录回退公共根）。
    seat: Arc<crate::seat::SeatSlot>,
    sessions: Arc<SessionService>,
    /// 运行表：run_id → 句柄。终态后由事件泵移除；查询回退磁盘水合。
    runs: Arc<RwLock<HashMap<String, RunEntry>>>,
}

struct RunEntry {
    token: CancellationToken,
    state: Arc<RwLock<RunState>>,
    tx: broadcast::Sender<WorkflowEvent>,
}

impl Clone for RunEntry {
    fn clone(&self) -> Self {
        Self {
            token: self.token.clone(),
            state: Arc::clone(&self.state),
            tx: self.tx.clone(),
        }
    }
}

/// WS 推送消息：连接建立先发全量快照，后续转发引擎增量事件。
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkflowWsMessage {
    State { state: RunState },
    Event { event: WorkflowEvent },
}

/// 命名工作流摘要（`<workspace>/.ava/workflows/<name>.json`）。
#[derive(Debug, Clone, Serialize)]
pub struct NamedWorkflow {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub path: String,
}

/// 事件泵：引擎 `EventSink` 实现——归约运行态 → 广播 WS → 终态落盘并移除运行表条目。
struct EventPump {
    run_id: String,
    tx: broadcast::Sender<WorkflowEvent>,
    state: Arc<RwLock<RunState>>,
    store: RunStore,
    runs: Arc<RwLock<HashMap<String, RunEntry>>>,
}

impl EventSink for EventPump {
    fn emit(&self, event: WorkflowEvent) {
        let terminal = matches!(event, WorkflowEvent::RunDone { .. });
        {
            let mut state = write_lock(&self.state);
            apply_event(&mut state, &event);
            state.updated_at = chrono::Utc::now().to_rfc3339();
        }
        let _ = self.tx.send(event);
        if terminal {
            let snapshot = read_lock(&self.state).clone();
            self.store.write_state(&self.run_id, &snapshot);
            write_lock(&self.runs).remove(&self.run_id);
        }
    }
}

fn read_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn write_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl WorkflowService {
    pub fn new(
        data_dir: PathBuf,
        seat: Arc<crate::seat::SeatSlot>,
        sessions: Arc<SessionService>,
    ) -> Self {
        Self {
            data_dir,
            seat,
            sessions,
            runs: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// 过渡包装（P6 删）：按座位分区（未登录回退公共根）。
    fn partition(&self) -> ava_harness::transcript::UserPartition {
        self.seat.partition_or_public(&self.data_dir)
    }

    /// 启动一次工作流 run：后台执行，立即返回运行态；进度经 `subscribe`（WS）推送。
    pub fn launch(
        &self,
        workspace: &Path,
        program: WorkflowProgram,
        args: Value,
        resume_from: Option<String>,
    ) -> Result<RunState, String> {
        program.validate().map_err(|e| e.to_string())?;
        let run_id = uuid::Uuid::new_v4().to_string();
        self.start_run(workspace, program, args, run_id, resume_from)
    }

    /// 断点恢复：读取 run 目录的程序快照并以同 run_id 重跑（journal 命中的调用不再 live 执行）。
    pub fn resume(
        &self,
        workspace: &Path,
        run_id: &str,
        args: Option<Value>,
    ) -> Result<RunState, String> {
        if read_lock(&self.runs).contains_key(run_id) {
            return Err(format!("run `{run_id}` is already running"));
        }
        let store = RunStore::for_workspace(&self.partition(), workspace);
        let program = store.read_program(run_id).ok_or_else(|| {
            format!("run `{run_id}` program snapshot not found under current workspace")
        })?;
        self.start_run(
            workspace,
            program,
            args.unwrap_or_else(|| Value::Object(serde_json::Map::new())),
            run_id.to_string(),
            None,
        )
    }

    /// 终止运行中的 run（取消令牌传导到引擎与派生的子智能体令牌）。
    pub fn kill(&self, run_id: &str) -> Result<(), String> {
        let entry = read_lock(&self.runs)
            .get(run_id)
            .cloned()
            .ok_or_else(|| format!("run `{run_id}` is not running"))?;
        entry.token.cancel();
        Ok(())
    }

    /// 运行态查询：内存优先，未命中读磁盘 `state.json`。
    pub fn get(&self, workspace: &Path, run_id: &str) -> Option<RunState> {
        if let Some(entry) = read_lock(&self.runs).get(run_id) {
            return Some(read_lock(&entry.state).clone());
        }
        RunStore::for_workspace(&self.partition(), workspace).read_state(run_id)
    }

    /// run 列表（当前工作区）：内存运行表 + 磁盘水合，按开始时间倒序。
    pub fn list(&self, workspace: &Path) -> Vec<RunState> {
        let workspace_text = workspace.to_string_lossy().to_string();
        let mut states: Vec<RunState> = read_lock(&self.runs)
            .values()
            .filter(|entry| read_lock(&entry.state).workspace == workspace_text)
            .map(|entry| read_lock(&entry.state).clone())
            .collect();
        let seen: Vec<String> = states.iter().map(|s| s.run_id.clone()).collect();
        for disk in RunStore::for_workspace(&self.partition(), workspace).list_states() {
            if !seen.contains(&disk.run_id) {
                states.push(disk);
            }
        }
        states.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        states
    }

    /// 订阅 run 事件流（WS）。仅运行中的 run 可订阅；终态 run 请经 `get` 查询。
    pub fn subscribe(&self, run_id: &str) -> Result<broadcast::Receiver<WorkflowEvent>, String> {
        read_lock(&self.runs)
            .get(run_id)
            .map(|entry| entry.tx.subscribe())
            .ok_or_else(|| format!("run `{run_id}` is not running"))
    }

    /// 列出工作区命名工作流（`<workspace>/.ava/workflows/*.json`，随仓库共享）。
    pub fn list_named(workspace: &Path) -> Vec<NamedWorkflow> {
        let dir = named_dir(workspace);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut named: Vec<NamedWorkflow> = entries
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
            .filter_map(|entry| {
                let name = entry.path().file_stem()?.to_string_lossy().to_string();
                let program = Self::load_named(workspace, &name).ok()?;
                Some(NamedWorkflow {
                    description: program.description,
                    name,
                    path: entry.path().to_string_lossy().to_string(),
                })
            })
            .collect();
        named.sort_by(|a, b| a.name.cmp(&b.name));
        named
    }

    /// 保存命名工作流（`<workspace>/.ava/workflows/<name>.json`，文件名取 `program.name`）。
    ///
    /// 落盘前做语义校验（[`WorkflowProgram::validate`]），保证保存的模板永远可启动；
    /// 同名文件直接覆盖（更新语义）；tmp + rename 原子写，与 run 终态落盘一致。
    pub fn save_named(workspace: &Path, program: &WorkflowProgram) -> Result<PathBuf, String> {
        let name = program.name.as_str();
        if name.is_empty() || name.contains(['/', '\\']) || name.contains("..") {
            return Err(format!("invalid workflow name `{name}`"));
        }
        program.validate().map_err(|e| e.to_string())?;
        let path = named_dir(workspace).join(format!("{name}.json"));
        let tmp = path.with_extension("json.tmp");
        serde_json::to_vec_pretty(program)
            .map_err(|e| e.to_string())
            .and_then(|bytes| {
                std::fs::create_dir_all(named_dir(workspace)).map_err(|e| e.to_string())?;
                std::fs::write(&tmp, bytes).map_err(|e| e.to_string())
            })
            .and_then(|()| std::fs::rename(&tmp, &path).map_err(|e| e.to_string()))?;
        Ok(path)
    }

    /// 加载命名工作流（名称即文件名去 `.json`；拒绝路径逃逸）。
    pub fn load_named(workspace: &Path, name: &str) -> Result<WorkflowProgram, String> {
        if name.is_empty() || name.contains(['/', '\\']) || name.contains("..") {
            return Err(format!("invalid workflow name `{name}`"));
        }
        let path = named_dir(workspace).join(format!("{name}.json"));
        let content = std::fs::read_to_string(&path)
            .map_err(|_| format!("named workflow `{name}` not found"))?;
        serde_json::from_str(&content)
            .map_err(|e| format!("invalid workflow program `{name}`: {e}"))
    }

    fn start_run(
        &self,
        workspace: &Path,
        program: WorkflowProgram,
        args: Value,
        run_id: String,
        resume_from: Option<String>,
    ) -> Result<RunState, String> {
        let store = RunStore::for_workspace(&self.partition(), workspace);
        // 过渡包装（P6 删）：按座位分区（未登录回退公共根）。
        let partition = self.partition();
        let host = self
            .sessions
            .workflow_subagent_host(&partition, workspace)?;
        let (tx, _) = broadcast::channel(256);
        let workspace_text = ava_harness::transcript::canonical_workspace_root(workspace)
            .to_string_lossy()
            .to_string();
        let state = Arc::new(RwLock::new(RunState::new(
            &run_id,
            &program,
            &workspace_text,
        )));
        // 程序快照落盘（供 resume 与审计）+ 旧 run GC（当前 run 豁免）。
        store.write_program(&run_id, &program);
        store.gc(KEEP_MAX_RUNS, &run_id);

        let token = CancellationToken::new();
        write_lock(&self.runs).insert(
            run_id.clone(),
            RunEntry {
                token: token.clone(),
                state: Arc::clone(&state),
                tx: tx.clone(),
            },
        );

        let ports = WorkflowPorts {
            agent_runner: Arc::new(HostAgentRunner::new(host)),
            events: Arc::new(EventPump {
                run_id: run_id.clone(),
                tx,
                state: Arc::clone(&state),
                store: store.clone(),
                runs: Arc::clone(&self.runs),
            }),
            journal: Arc::new(FileJournalStore::new(store.root().to_path_buf())),
        };
        let runs_table = Arc::clone(&self.runs);
        let task_run_id = run_id;
        tokio::spawn(async move {
            let outcome = run_program(
                &ports,
                &program,
                RunOptions {
                    run_id: &task_run_id,
                    args,
                    resume_from: resume_from.as_deref(),
                    token,
                },
            )
            .await;
            drop(ports);
            // 兜底清理（正常路径终态已由事件泵移除；此处幂等）。
            write_lock(&runs_table).remove(&task_run_id);
            tracing::info!(run_id = %task_run_id, status = ?outcome.status, "workflow run task exited");
        });

        let snapshot = read_lock(&state).clone();
        Ok(snapshot)
    }
}

/// 命名工作流目录：`<workspace>/.ava/workflows/`。
fn named_dir(workspace: &Path) -> PathBuf {
    workspace.join(".ava").join("workflows")
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
