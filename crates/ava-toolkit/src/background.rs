//! 后台命令执行后端 + jobs 装配（对齐 dsh：身份/生命周期归 [`JobRegistry`]）。
//!
//! 角色与用法：[`BackgroundManager`] 是 `run_in_background` / `BackgroundShell`
//! 两个工具的后端入口，职责收敛为一件事——**把一个管道进程接到 job 运行时上**：
//!
//! - spawn 时以 [`JobSpec::owner`] 绑定归属会话（所有权内建，无事后映射）；
//! - 双 reader 线程把剥离 ANSI 后的增量输出推入 registry 的输出环；
//! - 进程退出后等 reader 排空（有界），由 registry settle（first-wins）；
//! - 终止经启动时注入的 [`JobCancel`] 钩子：杀进程树 → 回收 → settle。
//!
//! 本模块不持任务身份、不存输出、不判状态——那些都是 registry 的职责。
//! 模型可见路径统一走进程后端（`std::process::Command` + 管道捕获）：
//! Windows ConPTY 下 `powershell -EncodedCommand` 执行完脚本后进程不退出
//! （`child.wait()` 永不返回），普通管道则可靠退出。

use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use crate::jobs::{Channel, JobCancel, JobError, JobId, JobOutcome, JobRegistry, JobSpec, JobStatus};

/// Windows：让后台任务自成进程组（`CREATE_NEW_PROCESS_GROUP`）。
///
/// 后台任务继承 ava-server 的控制台。Windows 的 `CTRL_C_EVENT` **无法限定到某个
/// 进程组**，会广播给共享同一控制台的所有进程——脚本里一句
/// `os.kill(pid, signal.CTRL_C_EVENT)` 就会连带打死 ava-server（表现为边车在
/// dev 态无 graceful shutdown、无 panic 地静默消失）。新建进程组后，控制台事件
/// 只作用于该组，ava-server 不再被误伤。
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// 一次后台 spawn 的完整规格。
#[derive(Debug, Clone)]
pub struct SpawnSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// 追加到继承环境之上的变量。
    pub env: Vec<(String, String)>,
    /// 审批卡片/会话列表展示用命令文本。
    pub display: String,
}

/// Windows 下杀整棵进程树（`taskkill /T /F`）；非 Windows 为空操作（管道进程
/// 由 `child.kill()` 兜底，后台工具会话与交互终端共用）。
pub(crate) fn kill_process_tree(pid: u32) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
    }
}

fn lock<'a, T>(m: &'a Mutex<T>, what: &'static str) -> MutexGuard<'a, T> {
    m.lock().unwrap_or_else(|poisoned| {
        tracing::warn!(what, "background mutex poisoned, recovering");
        poisoned.into_inner()
    })
}

/// 后台命令管理器：进程执行后端 + job 运行时的装配点。
pub struct BackgroundManager {
    registry: Arc<JobRegistry>,
}

static SHARED: OnceLock<Arc<BackgroundManager>> = OnceLock::new();

impl BackgroundManager {
    /// 新建独立实例（测试隔离用）。
    pub fn new() -> Arc<Self> {
        Arc::new(Self { registry: Arc::new(JobRegistry::new()) })
    }

    /// 进程级共享实例：后台任务必须跨注册表重建存活（会话恢复/子智能体）。
    pub fn shared() -> Arc<Self> {
        Arc::clone(SHARED.get_or_init(Self::new))
    }

    /// 以指定 job 运行时装配（测试隔离用）。
    pub fn with_registry(registry: Arc<JobRegistry>) -> Arc<Self> {
        Arc::new(Self { registry })
    }

    /// 注入 settle 转存根目录（装配期一次性；透传给 job 运行时，见
    /// [`JobRegistry::set_spill_root`]）。
    pub fn set_spill_root(&self, root: std::path::PathBuf) {
        self.registry.set_spill_root(root);
    }

    /// job 运行时（wait/read/kill/list/cleanup 的唯一权威）。
    pub fn registry(&self) -> Arc<JobRegistry> {
        Arc::clone(&self.registry)
    }

    /// 启动后台命令任务：spawn 进程 → registry 注册（所有权内建于 spawn）→
    /// 接线输出泵与结算。spawn 失败返回 [`JobError::Spawn`]；owner 并发超限
    /// 返回 [`JobError::LimitReached`]（孤儿进程随即被回收）。
    pub fn start_job(&self, spec: JobSpec, proc_spec: SpawnSpec) -> Result<JobId, JobError> {
        let mut cmd = std::process::Command::new(&proc_spec.program);
        cmd.args(&proc_spec.args)
            .current_dir(&proc_spec.cwd)
            .envs(proc_spec.env.iter().cloned())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        // 后台任务自成进程组：控制台事件（如脚本里的 CTRL_C_EVENT）不再广播到
        // ava-server 所在进程组，避免边车被误杀（见 CREATE_NEW_PROCESS_GROUP 注释）。
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
        let mut child = cmd
            .spawn()
            .map_err(|e| JobError::Spawn(format!("failed to start background process: {e}")))?;
        let pid = child.id();
        let stdout = child.stdout.take().ok_or(JobError::Spawn("no stdout".into()))?;
        let stderr = child.stderr.take().ok_or(JobError::Spawn("no stderr".into()))?;
        // 子进程句柄槽：kill 钩子与 reaper 共享；被取走即由取方负责回收+结算。
        let child_slot: Arc<Mutex<Option<std::process::Child>>> = Arc::new(Mutex::new(Some(child)));
        // kill reason 槽：cancel 钩子记录原因，结算方据此产出 Killed 终态。
        let reason_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        // job id 迟绑槽：cancel 钩子先于 registry.start 构造，settle 时取 id。
        let id_slot: Arc<OnceLock<JobId>> = Arc::new(OnceLock::new());

        let cancel: Arc<dyn JobCancel> = Arc::new(ProcCancel {
            pid,
            child_slot: Arc::clone(&child_slot),
            reason_slot: Arc::clone(&reason_slot),
            id_slot: Arc::clone(&id_slot),
            registry: Arc::clone(&self.registry),
        });
        let job_id = match self.registry.start(spec, cancel) {
            Ok(id) => id,
            // 并发超限：回收刚 spawn 的孤儿进程（未注册，无需 settle）。
            Err(e) => {
                if let Some(mut child) = lock(&child_slot, "child").take() {
                    kill_process_tree(pid);
                    let _ = child.kill();
                    let _ = child.wait();
                }
                return Err(e);
            }
        };
        let _ = id_slot.set(job_id);

        // 输出泵：reader 线程增量推入 registry 输出环（EOF 即结束）。
        // 产出早于注册的输出被 registry 静默忽略（注册在微秒级完成）。
        let sink_registry = Arc::clone(&self.registry);
        let sink_id = job_id;
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let pump = move |channel: Channel, text: &str| {
            sink_registry.append(&sink_id, channel, text);
        };
        let pump = Arc::new(pump);
        let mut reader_failed = false;
        for (pipe, channel, name, done_tx) in [
            (
                Box::new(stdout) as Box<dyn std::io::Read + Send>,
                Channel::Stdout,
                "out",
                done_tx.clone(),
            ),
            (
                Box::new(stderr) as Box<dyn std::io::Read + Send>,
                Channel::Stderr,
                "err",
                done_tx,
            ),
        ] {
            let pump = Arc::clone(&pump);
            if std::thread::Builder::new()
                .name(format!("ava-bg-{name}-{}", job_id.n()))
                .spawn(move || stream_reader(pipe, channel, pump, done_tx))
                .is_err()
            {
                reader_failed = true;
            }
        }
        if reader_failed {
            // reader 起不来：走 cancel 钩子杀进程并结算，任务不悬空。
            if let Some(mut child) = lock(&child_slot, "child").take() {
                kill_process_tree(pid);
                let _ = child.kill();
                let code = child.wait().ok().and_then(|s| s.code());
                settle_exit(&self.registry, job_id, &reason_slot, code);
            }
            return Ok(job_id);
        }

        // reaper 线程：等子进程退出（短轮询，不持锁）→ 等 reader 排空（有界，
        // 防孙子进程持有管道导致永不结算）→ settle（first-wins）。
        let reap_registry = Arc::clone(&self.registry);
        let reap_reason = Arc::clone(&reason_slot);
        let reap_slot = Arc::clone(&id_slot);
        let reap_child = Arc::clone(&child_slot);
        std::thread::Builder::new()
            .name(format!("ava-bg-reap-{}", job_id.n()))
            .spawn(move || {
                let code = loop {
                    {
                        let mut guard = lock(&reap_child, "child");
                        match guard.as_mut().and_then(|c| c.try_wait().ok()).and_then(|s| s) {
                            Some(status) => break status.code(),
                            // 句柄被 kill 钩子取走：该路径负责回收与结算。
                            None if guard.is_none() => return,
                            None => {}
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                };
                // reader 排空预算：正常退出管道随即关闭；有界防悬挂。
                for _ in 0..2 {
                    let _ =
                        done_rx.recv_timeout(std::time::Duration::from_secs(2));
                }
                if let Some(id) = reap_slot.get() {
                    settle_exit(&reap_registry, *id, &reap_reason, code);
                }
                let job = reap_slot.get().map(ToString::to_string).unwrap_or_default();
                tracing::info!(job = %job, exit_code = ?code, "background job process exited");
            })
            .map_err(|e| tracing::warn!(error = %e, "spawn reaper thread failed"))
            .ok();

        tracing::info!(job = %job_id, command = %proc_spec.display, "background job started");
        Ok(job_id)
    }
}

impl Default for BackgroundManager {
    fn default() -> Self {
        Self { registry: Arc::new(JobRegistry::new()) }
    }
}

/// 终止钩子：记录 kill reason → 杀进程树并回收 → 结算 `Killed`。
///
/// 在 registry 锁外被调用（[`JobRegistry::kill`] 契约）；杀树后短暂阻塞
/// 回收子进程（taskkill /F 强杀，毫秒级），与旧实现行为一致。
struct ProcCancel {
    pid: u32,
    child_slot: Arc<Mutex<Option<std::process::Child>>>,
    reason_slot: Arc<Mutex<Option<String>>>,
    id_slot: Arc<OnceLock<JobId>>,
    registry: Arc<JobRegistry>,
}

impl JobCancel for ProcCancel {
    fn cancel(&self, reason: &str) {
        *lock(&self.reason_slot, "kill_reason") = Some(reason.to_string());
        let code = {
            let mut guard = lock(&self.child_slot, "child");
            let Some(mut child) = guard.take() else {
                return; // 已退出且由 reaper 结算。
            };
            kill_process_tree(self.pid);
            let _ = child.kill();
            child.wait().ok().and_then(|s| s.code())
        };
        if let Some(id) = self.id_slot.get() {
            settle_exit(&self.registry, *id, &self.reason_slot, code);
        }
    }
}

/// 依据 kill reason 槽与退出码产出终态并 settle（first-wins，重复结算被忽略）：
/// 有 reason → `Killed`；退出码 0 → `Completed`；其余 → `Failed`。
fn settle_exit(
    registry: &JobRegistry,
    id: JobId,
    reason_slot: &Mutex<Option<String>>,
    code: Option<i32>,
) {
    let reason = lock(reason_slot, "kill_reason").clone();
    let outcome = match reason {
        Some(r) => JobOutcome {
            status: JobStatus::Killed,
            detail: Some(format!("stopped: {r}")),
            exit_code: code,
        },
        None => match code {
            Some(0) => JobOutcome { status: JobStatus::Completed, detail: None, exit_code: Some(0) },
            Some(n) => JobOutcome {
                status: JobStatus::Failed,
                detail: Some(format!("exit code: {n}")),
                exit_code: Some(n),
            },
            None => JobOutcome {
                status: JobStatus::Failed,
                detail: Some("process terminated without an exit code".into()),
                exit_code: None,
            },
        },
    };
    registry.settle(&id, outcome);
}

/// 输出泵：管道文本增量推送闭包（channel + 片段），由 reader 线程调用。
type OutputPump = Arc<dyn Fn(Channel, &str) + Send + Sync>;

/// 单个管道流 reader：阻塞读 → 剥离 ANSI → 推入输出泵，EOF 后发出完成信号。
fn stream_reader(
    mut reader: Box<dyn Read + Send>,
    channel: Channel,
    pump: OutputPump,
    done_tx: std::sync::mpsc::Sender<()>,
) {
    let mut stripper = crate::ansi::AnsiStripper::new();
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let mut out = String::new();
                stripper.feed(&chunk[..n], &mut out);
                if !out.is_empty() {
                    pump(channel, &out);
                }
            }
        }
    }
    let _ = done_tx.send(());
}
