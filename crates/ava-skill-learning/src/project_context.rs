//! 项目身份解析。
//!
//! 身份解析链（优先级递减，任一环命中即止）：
//! 1. `AVA_PROJECT_DIR` 环境变量（显式项目目录，由调用方注入便于测试）；
//! 2. git remote（origin）归一化身份 —— 同一仓库的不同 clone / worktree 共享；
//! 3. git 仓库根路径身份 —— 仓库内子目录归一到仓库根；
//! 4. 工作区路径哈希（fallback）—— 非 git 目录保持 per-path 隔离，与历史行为一致。
//!
//! 连续性锚定（D3 决策要点）：注册表身份（env / git-remote / git-root）**首次出现**
//! 时 `project_id` 锚定为当前工作区的路径哈希（与 `ava_harness::transcript::project_dir_for`
//! 算法逐字节一致），写入 `<学习根>/projects.json` 注册表；此后同一身份（如同仓库
//! 其他 clone）复用已锚定的 id —— 既有项目数据目录不迁移、projectId 连续，且跨
//! clone 共享 instinct（利于晋升「≥2 项目」的正确判定）。fallback 身份不写注册表
//! （id 由路径确定性派生）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// 注册表结构版本（不匹配则整体重置）。
const REGISTRY_VERSION: u32 = 1;
/// `lastSeenAt` 刷新写盘节流（5 分钟）。
const PERSIST_INTERVAL_MS: u64 = 5 * 60 * 1000;
/// 注册表 epoch0 时间戳（UTC 零点 ISO 表示）。
const EPOCH0_ISO: &str = "1970-01-01T00:00:00.000Z";

/// 注册表读改写串行化（多会话并发首现时避免互相覆盖）。
static REGISTRY_LOCK: Mutex<()> = Mutex::new(());
/// 上次注册表写盘时间（ms），用于 `lastSeenAt` 刷新节流。
static LAST_PERSIST_MS: AtomicU64 = AtomicU64::new(0);

/// 身份来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectIdentitySource {
    /// `AVA_PROJECT_DIR` 环境变量。
    ProjectDirEnv,
    /// git remote（origin）归一化身份。
    GitRemote,
    /// git 仓库根路径身份。
    GitRoot,
    /// 工作区路径哈希（fallback，非注册表身份）。
    Workspace,
}

impl ProjectIdentitySource {
    fn as_str(self) -> &'static str {
        match self {
            Self::ProjectDirEnv => "project_dir_env",
            Self::GitRemote => "git_remote",
            Self::GitRoot => "git_root",
            Self::Workspace => "workspace",
        }
    }
}

/// 解析后的项目身份（供观察记录与项目存储目录定位使用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectContext {
    pub project_id: String,
    pub project_name: String,
    /// 注册表身份键（fallback 身份为 `None`）。
    pub identity: Option<String>,
    pub source: ProjectIdentitySource,
}

/// 注册表条目：身份 → 锚定 projectId 映射 + 元数据。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectRecord {
    #[serde(rename = "projectId")]
    pub project_id: String,
    #[serde(rename = "projectName")]
    pub project_name: String,
    pub source: String,
    pub identity: String,
    #[serde(rename = "firstSeenAt")]
    pub first_seen_at: String,
    #[serde(rename = "lastSeenAt")]
    pub last_seen_at: String,
}

/// `projects.json` 注册表（`BTreeMap` 保证键序稳定，写盘 diff 友好）。
#[derive(Debug, Serialize, Deserialize)]
struct ProjectsRegistry {
    version: u32,
    #[serde(rename = "updatedAt")]
    updated_at: String,
    projects: BTreeMap<String, ProjectRecord>,
}

/// 解析项目身份（同步；git 环各执行一次子进程，失败静默降级下一环）。
///
/// - `env_project_dir`：调用方传入 `AVA_PROJECT_DIR` 值（`None` = 未设置；
///   由调用方读 env 而非本函数直读，避免测试改动进程环境变量）。
/// - `root_dir`：学习根目录覆盖（与 `ObservationStoreOptions.root_dir` 同语义）。
pub fn resolve_project_context(
    workspace: &Path,
    env_project_dir: Option<&str>,
    root_dir: Option<&Path>,
) -> ProjectContext {
    // 1. env：显式项目目录优先。
    if let Some(env_dir) = env_project_dir.map(str::trim).filter(|s| !s.is_empty()) {
        let identity = format!("project-dir:{env_dir}");
        return anchored_context(
            workspace,
            &identity,
            last_path_segment(env_dir),
            ProjectIdentitySource::ProjectDirEnv,
            root_dir,
        );
    }

    // 2. git remote（origin）：归一化后跨 clone/worktree 共享。
    if let Some(remote) = git_output(&["remote", "get-url", "origin"], workspace) {
        let normalized = normalize_git_remote(&remote);
        let identity = format!("git-remote:{normalized}");
        return anchored_context(
            workspace,
            &identity,
            project_name_from_remote(&normalized),
            ProjectIdentitySource::GitRemote,
            root_dir,
        );
    }

    // 3. git root：仓库内子目录归一到仓库根身份。
    if let Some(root) = git_output(&["rev-parse", "--show-toplevel"], workspace) {
        let identity = format!("git-root:{root}");
        return anchored_context(
            workspace,
            &identity,
            last_path_segment(&root),
            ProjectIdentitySource::GitRoot,
            root_dir,
        );
    }

    // 4. fallback：非 git 目录按工作区路径哈希隔离（不注册，与历史行为一致）。
    ProjectContext {
        project_id: workspace_dir_id(workspace),
        project_name: workspace
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("project")
            .to_string(),
        identity: None,
        source: ProjectIdentitySource::Workspace,
    }
}

/// 注册表身份解析：命中注册表复用锚定 id（节流刷新 lastSeenAt）；
/// 首现锚定为当前工作区路径哈希并写盘锁定。
fn anchored_context(
    workspace: &Path,
    identity: &str,
    project_name: String,
    source: ProjectIdentitySource,
    root_dir: Option<&Path>,
) -> ProjectContext {
    let _guard = REGISTRY_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let registry_path = projects_registry_path(root_dir);
    let mut registry = read_projects_registry(&registry_path);

    if let Some(existing) = registry.projects.get(identity) {
        let project_id = existing.project_id.clone();
        let project_name = existing.project_name.clone();
        let now_ms = now_unix_ms();
        if now_ms.saturating_sub(LAST_PERSIST_MS.load(Ordering::Relaxed)) > PERSIST_INTERVAL_MS {
            if let Some(record) = registry.projects.get_mut(identity) {
                record.last_seen_at = now_iso();
            }
            registry.updated_at = now_iso();
            write_projects_registry(&registry_path, &registry);
            LAST_PERSIST_MS.store(now_ms, Ordering::Relaxed);
        }
        return ProjectContext {
            project_id,
            project_name,
            identity: Some(identity.to_string()),
            source,
        };
    }

    let now = now_iso();
    let project_id = workspace_dir_id(workspace);
    registry.projects.insert(
        identity.to_string(),
        ProjectRecord {
            project_id: project_id.clone(),
            project_name: project_name.clone(),
            source: source.as_str().to_string(),
            identity: identity.to_string(),
            first_seen_at: now.clone(),
            last_seen_at: now.clone(),
        },
    );
    registry.updated_at = now;
    write_projects_registry(&registry_path, &registry);
    LAST_PERSIST_MS.store(now_unix_ms(), Ordering::Relaxed);
    ProjectContext { project_id, project_name, identity: Some(identity.to_string()), source }
}

/// 注册表文件路径：`<学习根>/projects.json`（学习根解析与观察存储同源）。
fn projects_registry_path(root_dir: Option<&Path>) -> PathBuf {
    root_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| crate::observation::data_dir().join("skill-learning"))
        .join("projects.json")
}

fn read_projects_registry(path: &Path) -> ProjectsRegistry {
    let empty = || ProjectsRegistry {
        version: REGISTRY_VERSION,
        updated_at: EPOCH0_ISO.to_string(),
        projects: BTreeMap::new(),
    };
    let Ok(content) = std::fs::read_to_string(path) else {
        return empty();
    };
    // 损坏注册表不阻塞解析（整体重置为空）。
    match serde_json::from_str::<ProjectsRegistry>(&content) {
        Ok(r) if r.version == REGISTRY_VERSION => r,
        _ => empty(),
    }
}

fn write_projects_registry(path: &Path, registry: &ProjectsRegistry) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(body) = serde_json::to_string_pretty(registry) else {
        return;
    };
    // tmp + rename 原子写（对齐平台数据落盘约定）。
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, format!("{body}\n")).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// 工作区路径锚定 id（与 `ava_harness::transcript::project_dir_for` 算法逐行为一致，
/// 即 dsh 兼容的 `projectKey` 可读键；本 crate 不依赖会话级 crate，此处复刻实现
/// 保证锚定连续性）。输入同样先剥离 Windows `\\?\` verbatim 前缀，与
/// transcript 侧对 `canonicalize` 产物的处理保持一致。
fn workspace_dir_id(workspace: &Path) -> String {
    let raw = workspace.to_string_lossy();
    let cleaned = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        raw.strip_prefix(r"\\?\")
            .map(str::to_string)
            .unwrap_or_else(|| raw.to_string())
    };
    project_key(&cleaned)
}

/// dsh 兼容 `projectKey`（与 `ava_harness::transcript::project_key` 逐行为一致）：
/// 分隔符折叠为 `-`、安全字符保留、其余转义 `~XXXX`、去首 `-`、截断 251、`--` 包裹。
pub(crate) fn project_key(cwd: &str) -> String {
    assert!(!cwd.is_empty(), "cannot encode an empty project path");
    let mut readable = String::with_capacity(cwd.len() + 8);
    let mut separator_run = false;
    for unit in cwd.encode_utf16() {
        if matches!(unit, 0x2F | 0x5C | 0x3A) {
            if !separator_run {
                readable.push('-');
            }
            separator_run = true;
        } else if matches!(
            unit,
            0x2D | 0x2E | 0x30..=0x39 | 0x41..=0x5A | 0x5F | 0x61..=0x7A
        ) {
            readable.push(unit as u8 as char);
            separator_run = false;
        } else {
            readable.push_str(&format!("~{unit:04X}"));
            separator_run = false;
        }
    }
    let slug: String = readable.trim_start_matches('-').to_string();
    let slug = if slug.is_empty() { "root".to_string() } else { slug };
    format!("--{}--", slug.chars().take(251).collect::<String>())
}

/// 执行 git 子命令（失败 / 空输出返回 `None`；stderr 丢弃，静默降级）。
fn git_output(args: &[&str], cwd: &Path) -> Option<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let trimmed = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if trimmed.is_empty() { None } else { Some(trimmed) }
}

/// 归一化 git remote：统一斜杠、去 `.git` 后缀（忽略大小写）与尾斜杠、小写。
fn normalize_git_remote(remote: &str) -> String {
    let mut normalized = remote.trim().replace('\\', "/");
    if normalized.len() >= 4 && normalized[normalized.len() - 4..].eq_ignore_ascii_case(".git") {
        normalized.truncate(normalized.len() - 4);
    }
    while normalized.ends_with('/') {
        normalized.pop();
    }
    normalized.to_lowercase()
}

/// 从归一化 remote 提取项目名（最后一个 `/` 或 `:` 后的段）。
fn project_name_from_remote(remote: &str) -> String {
    remote
        .rsplit(['/', ':'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("project")
        .to_string()
}

/// 路径/字符串最后一个路径段（兼容 `/` 与 `\`；空串回退 `project`）。
fn last_path_segment(value: &str) -> String {
    let segment = value.rsplit(['/', '\\']).next().unwrap_or("");
    if segment.is_empty() { "project".to_string() } else { segment.to_string() }
}

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn now_iso() -> String {
    crate::instinct::unix_to_iso(now_unix_ms() / 1000)
}

#[cfg(test)]
#[path = "project_context_tests.rs"]
mod tests;
