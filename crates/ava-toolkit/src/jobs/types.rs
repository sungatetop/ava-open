//! jobs 运行时词汇表：身份、生命周期状态与只读投影。

use std::fmt;
use std::sync::Arc;

/// 会话标识（所有权边界）：job 按 owner 隔离，跨会话不可见。
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SessionId(Arc<str>);

impl SessionId {
    pub fn new(id: impl Into<Arc<str>>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SessionId({self})")
    }
}

/// 任务类别：当前仅命令行任务，预留扩展。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum JobKind {
    Bash,
}

impl JobKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bash => "bash",
        }
    }
}

/// 任务标识：`bash-3` 形式，内部为单调序号。
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JobId {
    kind: JobKind,
    n: u64,
}

impl JobId {
    pub fn new(kind: JobKind, n: u64) -> Self {
        Self { kind, n }
    }

    /// 序号（单调递增，反映启动顺序）。
    pub fn n(self) -> u64 {
        self.n
    }

    /// 解析 `bash-3` 形式的显示标识（工具层字符串入参）。
    pub fn parse(s: &str) -> Option<Self> {
        let (kind, n) = s.split_once('-')?;
        let kind = match kind {
            "bash" => JobKind::Bash,
            _ => return None,
        };
        Some(Self { kind, n: n.parse().ok()? })
    }
}

impl fmt::Display for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.kind.as_str(), self.n)
    }
}

impl fmt::Debug for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "JobId({self})")
    }
}

/// 任务生命周期状态：`Running`/`Stopping` 为非终态，其余三值为终态。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum JobStatus {
    Running,
    Stopping,
    Completed,
    Killed,
    Failed,
}

impl JobStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Killed | Self::Failed)
    }

    /// 工具面/通知用的稳定字符串形态。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Stopping => "stopping",
            Self::Completed => "completed",
            Self::Killed => "killed",
            Self::Failed => "failed",
        }
    }
}

/// 终态结果：settle 恰好一次；`detail` 携带可解释原因（kill reason、退出码等）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobOutcome {
    /// 终态三选一（非终态值被 [`JobRegistry::settle`] 拒绝）。
    pub status: JobStatus,
    pub detail: Option<String>,
    pub exit_code: Option<i32>,
}

/// 启动规格：所有权内建于 spawn（根治点：消灭事后映射）。
#[derive(Clone, Debug)]
pub struct JobSpec {
    pub kind: JobKind,
    /// 人类可读标签（命令文本），用于 list/通知展示。
    pub label: String,
    pub owner: SessionId,
}

/// kill 请求来源：决定 settle 通知是否抑制（`SettledEvent::killed_by_model`）。
///
/// `Model` 表示模型经 BackgroundShell kill action 主动终止——kill 工具结果即
/// 送达，settle 通知应抑制；`System` 表示系统/用户侧路径（工具取消清理、
/// 会话销毁、超时等），settle 通知正常投递。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KillOrigin {
    Model,
    System,
}

/// 终止钩子：[`JobRegistry::kill`] 与 [`JobRegistry::cleanup_owner`] 转发。
///
/// 实现契约：幂等、同步、不阻塞长；请求终止后由生产者负责最终 settle
/// （`Killed` 或 `Failed`）。
pub trait JobCancel: Send + Sync + 'static {
    fn cancel(&self, reason: &str);
}

/// 只读投影（wait / get / list 的返回形态）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobView {
    pub id: JobId,
    pub label: String,
    pub owner: SessionId,
    pub status: JobStatus,
    /// 启动时刻（unix ms）。
    pub started_at: u64,
    /// settle 时刻（unix ms）。
    pub finished_at: Option<u64>,
    /// 已落地总字节数（含被 retention 丢弃的）。
    pub output_total: u64,
    /// 环内最早仍保留的字节偏移（`earliest > 0` 即曾有丢失）。
    pub output_earliest: u64,
    pub outcome: Option<JobOutcome>,
    /// settle 转存文件的绝对路径（仅终态且转存成功时存在；越界复查用）。
    pub log_file: Option<String>,
}
