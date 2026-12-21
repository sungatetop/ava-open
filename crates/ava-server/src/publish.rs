//! git 远端发布的宿主受信模块（ADR-001 D2）。
//!
//! 信任边界：本模块是唯一读取 `git:{host}` 凭据并调用 [`ava_worktree::publish`]
//! 的位置；agent 工具注册表中不注册任何发布入口。
//!
//! 编排流程：
//! 1. 校验 `worktree_path` 归属本仓 `.agents/worktrees/<slug>`（canonicalize 防 `..`）；
//! 2. 由 `origin` URL 解析 host，从分区密钥存储取 `git:{host}` 凭据；
//! 3. 调执行器推送（fixed argv + pin 环境 + 凭据脱敏）；
//! 4. 收据原子落盘 `<repo>/.agents/worktree-state/publish/<op_id>.json`（tmp + rename）。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use ava_harness::transcript::UserPartition;
use ava_worktree::{HostCredential, PublishInput, PublishOutcome, RejectionReason};

use crate::secrets::{SecretStore, git_host_key};
use crate::utils::workspace::strip_verbatim_prefix;

/// 收据存放子目录（相对 `<repo>/.agents/worktree-state`）。
const PUBLISH_STATE_DIR: &str = "publish";

/// 受信发布请求（由 HTTP 路由构造）。
#[derive(Debug, Clone, Deserialize)]
pub struct PublishRequest {
    /// worktree 绝对路径（须位于 `<repo>/.agents/worktrees/<slug>`）。
    pub worktree_path: String,
    /// 目标远端分支名（普通分支名，非完整 ref）。
    pub branch: String,
    /// CAS 安全网：调用方观察到的远端 tip。
    #[serde(default)]
    pub expected_head: Option<String>,
}

/// 受信发布结果。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum PublishReceiptOutcome {
    Published { observed_head: String },
    Rejected { reason: ReceiptRejection },
    Unknown,
}

/// 收据中的拒绝原因（序列化为扁平 JSON）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptRejection {
    NonFastForward,
    LeaseMismatch,
    HeadMismatch {
        expected_local_head: String,
        observed_remote_head: Option<String>,
    },
    RemoteRejected(String),
}

impl From<&RejectionReason> for ReceiptRejection {
    fn from(reason: &RejectionReason) -> Self {
        match reason {
            RejectionReason::NonFastForward => Self::NonFastForward,
            RejectionReason::LeaseMismatch => Self::LeaseMismatch,
            RejectionReason::HeadMismatch {
                expected_local_head,
                observed_remote_head,
            } => Self::HeadMismatch {
                expected_local_head: expected_local_head.clone(),
                observed_remote_head: observed_remote_head.clone(),
            },
            RejectionReason::RemoteRejected(text) => Self::RemoteRejected(text.clone()),
        }
    }
}

/// 发布收据（原子落盘于 `<repo>/.agents/worktree-state/publish/<op_id>.json`）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PublishReceipt {
    pub op_id: String,
    pub timestamp: String,
    pub repo_root: String,
    pub worktree_path: String,
    pub branch: String,
    pub expected_head: Option<String>,
    pub credential_host: String,
    #[serde(flatten)]
    pub outcome: PublishReceiptOutcome,
}

/// 发布错误（不携带凭据）。
#[derive(Debug, thiserror::Error)]
pub enum PublishError {
    #[error("invalid worktree_path: {0}")]
    InvalidWorktreePath(String),
    #[error("invalid branch: {0}")]
    InvalidBranch(String),
    #[error("cannot resolve origin host: {0}")]
    OriginHost(String),
    #[error("missing credential `{0}` in secrets store")]
    MissingCredential(String),
    #[error("publish failed: {0}")]
    Executor(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// `git remote get-url origin` 解析器：从 origin URL 提取 host（小写）。
///
/// 支持 `https://host/...`、`ssh://git@host/...`、`git@host:path` 三种形态；
/// 不含 scheme 的本地路径（如测试用 bare remote 磁盘路径）返回 `None`。
pub fn origin_host_from_url(url: &str) -> Option<String> {
    let url = url.trim();
    if let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .or_else(|| url.strip_prefix("ssh://"))
    {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host_port = authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority);
        let host = host_port.split(':').next().unwrap_or("");
        if host.is_empty() {
            return None;
        }
        return Some(host.to_ascii_lowercase());
    }
    // scp-like: `git@github.com:owner/repo.git`
    if let Some((left, right)) = url.rsplit_once(':') {
        if !right.is_empty() && !right.starts_with('/') && !right.starts_with('\\') {
            let host = left.rsplit_once('@').map(|(_, h)| h).unwrap_or(left);
            // 排除 Windows 盘符（如 `C:\path`）与含 `/` 的本地路径。
            if !host.is_empty() && !host.contains('/') && !host.contains('\\') {
                return Some(host.to_ascii_lowercase());
            }
        }
    }
    None
}

/// 由 origin host 构造 host 凭据（GitHub 走 `x-access-token` 惯例，其余 host 同法）。
pub fn credential_for_host(host: &str, token: &str) -> HostCredential {
    if host.eq_ignore_ascii_case("github.com") {
        HostCredential::github(token)
    } else {
        HostCredential::basic(host, "x-access-token", token)
    }
}

/// 校验 `worktree_path` 属于本仓 `.agents/worktrees/<slug>`，返回 `(repo_root, canonical_worktree_path)`。
///
/// 规则：`worktree_path` 必须是绝对路径、无 `..`、目录存在；其 canonical 形态必须恰好是
/// `<repo_root_canonical>/.agents/worktrees/<slug>`（slug 为单层目录名），主仓根由父链
/// 三段结构反推并确认含 `.git`。
pub fn resolve_worktree_repo(worktree_path: &str) -> Result<(PathBuf, PathBuf), PublishError> {
    let raw = worktree_path.trim();
    if raw.is_empty() {
        return Err(PublishError::InvalidWorktreePath("path is required".into()));
    }
    let cand = Path::new(raw);
    if !cand.is_absolute() {
        return Err(PublishError::InvalidWorktreePath(
            "worktree_path must be absolute".into(),
        ));
    }
    if cand.components().any(|c| c == std::path::Component::ParentDir) {
        return Err(PublishError::InvalidWorktreePath(
            "worktree_path must not contain `..`".into(),
        ));
    }
    if !cand.is_dir() {
        return Err(PublishError::InvalidWorktreePath(format!(
            "not a directory: {raw}"
        )));
    }
    let canon = strip_verbatim_prefix(
        cand.canonicalize()
            .map_err(|e| PublishError::InvalidWorktreePath(format!("canonicalize failed: {e}")))?,
    );
    // 结构：<repo>/.agents/worktrees/<slug>
    let slug = canon
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| PublishError::InvalidWorktreePath("missing worktree slug".into()))?;
    ava_worktree::validate_slug(slug)
        .map_err(|e| PublishError::InvalidWorktreePath(e.to_string()))?;
    let worktrees_parent = canon
        .parent()
        .ok_or_else(|| PublishError::InvalidWorktreePath("missing worktrees dir".into()))?;
    if worktrees_parent.file_name().and_then(|n| n.to_str()) != Some("worktrees") {
        return Err(PublishError::InvalidWorktreePath(
            "worktree must live under <repo>/.agents/worktrees/<slug>".into(),
        ));
    }
    let agents_dir = worktrees_parent
        .parent()
        .ok_or_else(|| PublishError::InvalidWorktreePath("missing .agents dir".into()))?;
    if agents_dir.file_name().and_then(|n| n.to_str()) != Some(".agents") {
        return Err(PublishError::InvalidWorktreePath(
            "worktree must live under <repo>/.agents/worktrees/<slug>".into(),
        ));
    }
    let repo_root = agents_dir
        .parent()
        .ok_or_else(|| PublishError::InvalidWorktreePath("missing repo root".into()))?
        .to_path_buf();
    if !repo_root.join(".git").exists() {
        return Err(PublishError::InvalidWorktreePath(format!(
            "not a git repository: {}",
            repo_root.display()
        )));
    }
    Ok((repo_root, canon))
}

/// 读取 `origin` URL（经 ava-worktree 的 pin 环境，避免全局/系统配置干扰）。
async fn origin_url(repo_root: &Path) -> Result<String, PublishError> {
    // 复用 ava_worktree 的 pin git 执行入口为 crate 私有；此处直连 tokio 子进程，
    // 只做只读 remote URL 查询，不涉及凭据与 hooks。
    let output = tokio::process::Command::new(if cfg!(windows) { "git.exe" } else { "git" })
        .args(["--no-pager", "remote", "get-url", "origin"])
        .current_dir(repo_root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .output()
        .await
        .map_err(|e| PublishError::OriginHost(format!("failed to run git: {e}")))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(PublishError::OriginHost(if err.is_empty() {
            "no origin remote configured".into()
        } else {
            err
        }));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// 读取 `origin` host。
async fn resolve_origin_host(repo_root: &Path) -> Result<String, PublishError> {
    let url = origin_url(repo_root).await?;
    origin_host_from_url(&url).ok_or_else(|| {
        PublishError::OriginHost(format!(
            "origin is not a URL with a host (likely a local path): {url}"
        ))
    })
}

/// 收据目录：`<repo>/.agents/worktree-state/publish`。
fn receipts_dir(repo_root: &Path) -> PathBuf {
    repo_root.join(".agents").join("worktree-state").join(PUBLISH_STATE_DIR)
}

/// 原子写 JSON 收据（tmp + rename）。
fn write_receipt(repo_root: &Path, receipt: &PublishReceipt) -> Result<PathBuf, PublishError> {
    let dir = receipts_dir(repo_root);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.json", receipt.op_id));
    let tmp = dir.join(format!("{}.json.tmp", receipt.op_id));
    let bytes = serde_json::to_vec_pretty(receipt)
        .map_err(|e| PublishError::Executor(format!("receipt serialize: {e}")))?;
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

/// 列出收据（时间倒序：按 op_id 前缀时间戳排序后倒排）。
pub fn list_receipts(repo_root: &Path) -> Result<Vec<PublishReceipt>, PublishError> {
    let dir = receipts_dir(repo_root);
    let mut receipts = Vec::new();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Ok(receipts);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if let Ok(receipt) = serde_json::from_slice::<PublishReceipt>(&bytes) {
            receipts.push(receipt);
        }
    }
    receipts.sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then(b.op_id.cmp(&a.op_id)));
    Ok(receipts)
}

/// 受信发布编排：校验 → 取凭据 → 执行 → 落收据。
///
/// `lookup` 接收密钥键（`git:{host}`）并同步返回 token；路由层据此在短临界区内
/// 读取（不跨 await 持锁），单测可直接用 [`SecretStore::get_in`] 适配。
pub async fn publish_with_token_lookup<F>(
    request: &PublishRequest,
    lookup: F,
) -> Result<(PublishReceipt, PathBuf), PublishError>
where
    F: FnOnce(&str) -> Option<String>,
{
    let (repo_root, worktree_path) = resolve_worktree_repo(&request.worktree_path)?;
    let branch = ava_worktree::validate_publish_branch(&request.branch)
        .map_err(|e| PublishError::InvalidBranch(e.to_string()))?;
    let host = resolve_origin_host(&repo_root).await?;
    let key = git_host_key(&host);
    let token = lookup(&key).ok_or(PublishError::MissingCredential(key))?;
    publish_resolved(
        &repo_root,
        &worktree_path,
        branch,
        &host,
        &token,
        request.expected_head.as_deref(),
        /*timeout_override_secs*/ None,
    )
    .await
}

/// 已解析 host/凭据后的发布编排：调执行器 → 结果映射 → 原子落收据。
async fn publish_resolved(
    repo_root: &Path,
    worktree_path: &Path,
    branch: &str,
    host: &str,
    token: &str,
    expected_head: Option<&str>,
    timeout_override_secs: Option<u64>,
) -> Result<(PublishReceipt, PathBuf), PublishError> {
    let credential = credential_for_host(host, token);
    let credential_host = credential.host().to_string();

    let input = PublishInput {
        repo_root: repo_root.to_path_buf(),
        worktree_path: worktree_path.to_path_buf(),
        branch: branch.to_string(),
        expected_head: expected_head.map(str::to_string),
        credential,
        timeout_override_secs,
    };
    let outcome = ava_worktree::publish(input)
        .await
        .map_err(|e| PublishError::Executor(e.to_string()))?;
    let receipt_outcome = match outcome {
        PublishOutcome::Published { observed_head } => {
            PublishReceiptOutcome::Published { observed_head }
        }
        PublishOutcome::Rejected { reason } => PublishReceiptOutcome::Rejected {
            reason: ReceiptRejection::from(&reason),
        },
        PublishOutcome::Unknown => PublishReceiptOutcome::Unknown,
    };
    let now = chrono::Utc::now();
    let receipt = PublishReceipt {
        op_id: format!("{}-{}", now.format("%Y%m%dT%H%M%SZ"), uuid::Uuid::new_v4().simple()),
        timestamp: now.to_rfc3339(),
        repo_root: repo_root.display().to_string(),
        worktree_path: worktree_path.display().to_string(),
        branch: branch.to_string(),
        expected_head: expected_head.map(str::to_string),
        credential_host,
        outcome: receipt_outcome,
    };
    let path = write_receipt(repo_root, &receipt)?;
    Ok((receipt, path))
}

/// 便捷入口：从分区密钥存储读取 `git:{host}` 凭据后执行发布。
///
/// 返回值 `(receipt, receipt_path)`；任何执行器结果（Published/Rejected/Unknown）
/// 都会落收据。凭据缺失、路径/分支非法等前置错误不落收据。
pub async fn publish(
    secrets: &SecretStore,
    partition: &UserPartition,
    request: &PublishRequest,
) -> Result<(PublishReceipt, PathBuf), PublishError> {
    publish_with_token_lookup(request, |key| secrets.get_in(partition, key)).await
}

#[cfg(test)]
#[path = "publish_tests.rs"]
mod tests;
