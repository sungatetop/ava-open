//! git 远端发布执行器（纯 git 子进程封装）。
//!
//! 信任边界：本模块**不读取任何凭据存储**，`HostCredential` 仅由受信调用方
//! （ava-server 发布模块）经参数注入；agent 工具面不暴露本模块入口。
//!
//! 纪律（对齐 ADR-001 D3/D4）：
//! - 远端固定 `origin`，请求不得携带 URL / 额外参数；
//! - `--porcelain` 输出；`expected_head` 一致时附 `--force-with-lease` 作 CAS
//!   安全网；禁 `--force`；
//! - 推后 `ls-remote` 校验 observed head；
//! - 超时 / 断连 → `Unknown`（不可直接重推，须人工核对远端）；
//! - 输出与错误文本经凭据脱敏。

use std::path::PathBuf;

use base64::Engine;
use zeroize::Zeroizing;

use crate::WorktreeError;
use crate::git::{self, NETWORK_TIMEOUT_SECS};

/// 远端主机凭据（由受信调用方注入；Debug 输出已脱敏）。
pub struct HostCredential {
    host: String,
    username: Zeroizing<String>,
    token: Zeroizing<String>,
}

impl HostCredential {
    /// 构造基本认证凭据（`username:token`）。
    pub fn basic(
        host: impl Into<String>,
        username: impl Into<String>,
        token: impl Into<String>,
    ) -> Self {
        Self {
            host: host.into(),
            username: Zeroizing::new(username.into()),
            token: Zeroizing::new(token.into()),
        }
    }

    /// GitHub PAT 惯例（用户名固定 `x-access-token`）。
    pub fn github(token: impl Into<String>) -> Self {
        Self::basic("github.com", "x-access-token", token)
    }

    /// 凭据对应主机（如 `github.com`），供收据记录。
    pub fn host(&self) -> &str {
        &self.host
    }

    /// `Authorization` 头的值（`Basic <base64(username:token)>`）。
    fn authorization_header(&self) -> Zeroizing<String> {
        let raw = Zeroizing::new(format!("{}:{}", *self.username, *self.token));
        let encoded = base64::engine::general_purpose::STANDARD.encode(raw.as_bytes());
        Zeroizing::new(format!("Basic {encoded}"))
    }

    /// 脱敏用的敏感串列表（token 原文、base64 串、header 值）。
    fn redaction_secrets(&self) -> Vec<String> {
        let header = self.authorization_header();
        let encoded = header
            .rsplit_once(' ')
            .map(|(_, b)| b.to_string())
            .unwrap_or_default();
        [
            self.token.to_string(),
            encoded,
            header.to_string(),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect()
    }
}

impl std::fmt::Debug for HostCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostCredential")
            .field("host", &self.host)
            .field("username", &"<redacted>")
            .field("token", &"<redacted>")
            .finish()
    }
}

/// 发布请求（由 ava-server 受信模块构造；路径归属校验在调用方完成）。
#[derive(Debug)]
pub struct PublishInput {
    /// 主仓库根（canonical）。
    pub repo_root: PathBuf,
    /// 待发布的 worktree 路径（推送其当前 HEAD）。
    pub worktree_path: PathBuf,
    /// 目标远端分支名（映射到 `refs/heads/<branch>`）。
    pub branch: String,
    /// CAS 安全网：调用方观察到的远端 tip（一致时附 `--force-with-lease`）。
    pub expected_head: Option<String>,
    /// 注入的凭据。
    pub credential: HostCredential,
    /// 超时覆盖（秒）；`None` 用网络默认 120s。单测用于触发 Unknown 路径。
    pub timeout_override_secs: Option<u64>,
}

/// 发布结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublishOutcome {
    /// 推送成功且 `ls-remote` 校验 observed head 一致。
    Published { observed_head: String },
    /// 明确被拒绝（远端状态未变或无法确认一致性）。
    Rejected { reason: RejectionReason },
    /// 超时 / 断连：远端是否已更新未知，必须人工核对后再重试。
    Unknown,
}

/// 拒绝原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RejectionReason {
    /// 远端分支前进，非快进推送被拒。
    NonFastForward,
    /// `--force-with-lease` 的期望值（`expected_head`）与远端不符。
    LeaseMismatch,
    /// 推送后 `ls-remote` 观察到的 head 与推送的本地 head 不一致。
    HeadMismatch {
        expected_local_head: String,
        observed_remote_head: Option<String>,
    },
    /// 远端明确拒绝（stderr 已脱敏）。
    RemoteRejected(String),
}

/// 校验目标分支名：只允许 `refs/heads/` 下的普通分支名（禁 `refs/` 前缀、
/// 禁 `-` 开头、禁 `..` / `@{` / 空白 / 控制字符）。
pub fn validate_publish_branch(branch: &str) -> Result<&str, WorktreeError> {
    let invalid = |why: &str| WorktreeError::InvalidPublish(format!("branch `{branch}`: {why}"));
    if branch.is_empty() {
        return Err(invalid("empty"));
    }
    if branch.starts_with('-') || branch.starts_with('/') || branch.ends_with('/') {
        return Err(invalid("leading `-`/`/` or trailing `/`"));
    }
    if branch.starts_with("refs/") {
        return Err(invalid("must be a plain branch name, not a full ref"));
    }
    if branch.contains("..") || branch.contains("@{") {
        return Err(invalid("rejected by git ref rules"));
    }
    if !branch
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
    {
        return Err(invalid("character outside [A-Za-z0-9._/-]"));
    }
    for seg in branch.split('/') {
        if seg.is_empty() {
            return Err(invalid("empty path segment"));
        }
        if seg.starts_with('.') || seg.ends_with(".lock") {
            return Err(invalid("segment starts with `.` or ends with `.lock`"));
        }
    }
    Ok(branch)
}

/// 对文本中的凭据串做脱敏替换。
fn redact(mut text: String, secrets: &[String]) -> String {
    for s in secrets {
        if !s.is_empty() {
            text = text.replace(s.as_str(), "***");
        }
    }
    text
}

/// 判断 git 输出是否属于传输层故障（断连/超时/DNS）；是则结果应为 `Unknown`。
fn is_transport_failure(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "could not resolve host",
        "connection refused",
        "connection reset",
        "connection timed out",
        "operation timed out",
        "rpc failed",
        "early eof",
        "the remote end hung up",
        "unable to access",
        "failed to connect",
        "ssl",
        "tls",
        "proxy",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

/// 从 push 输出（已脱敏）分类拒绝原因。
fn classify_rejection(text: &str) -> RejectionReason {
    let lower = text.to_lowercase();
    if lower.contains("stale info") || lower.contains("does not match") || lower.contains("lease") {
        return RejectionReason::LeaseMismatch;
    }
    if lower.contains("non-fast-forward")
        || lower.contains("fetch first")
        || lower.contains("failed to push some refs")
        || lower.contains("rejected")
    {
        return RejectionReason::NonFastForward;
    }
    RejectionReason::RemoteRejected(text.trim().to_string())
}

/// 解析 `git ls-remote origin <ref>` 输出中目标 ref 的 SHA。
fn parse_ls_remote_sha(stdout: &str, target_ref: &str) -> Option<String> {
    stdout.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let sha = parts.next()?;
        let name = parts.next()?;
        (name == target_ref).then(|| sha.to_string())
    })
}

/// 纯 git 子进程封装：发布 worktree 当前 HEAD 到 `origin` 的目标分支。
///
/// 凭据只经参数传入，本函数不读任何存储；不写收据（收据由 ava-server 落盘）。
pub async fn publish(input: PublishInput) -> Result<PublishOutcome, WorktreeError> {
    let branch = validate_publish_branch(&input.branch)?;
    let target_ref = format!("refs/heads/{branch}");
    let local_head = git::head_sha(&input.worktree_path)
        .await
        .ok_or_else(|| WorktreeError::GitFailed {
            cmd: "rev-parse HEAD".into(),
            stderr: "cannot resolve worktree HEAD".into(),
        })?;
    let secrets = input.credential.redaction_secrets();
    let header = Zeroizing::new(format!(
        "http.extraHeader=Authorization: {}",
        input.credential.authorization_header().as_str()
    ));
    let timeout = input.timeout_override_secs.unwrap_or(NETWORK_TIMEOUT_SECS);

    let lease = input
        .expected_head
        .as_ref()
        .map(|expect| format!("--force-with-lease={target_ref}:{expect}"));
    let refspec = format!("HEAD:{target_ref}");
    let mut args: Vec<&str> = vec!["-c", header.as_str(), "push", "--porcelain"];
    if let Some(l) = lease.as_deref() {
        args.push(l);
    }
    args.push("origin");
    args.push(&refspec);

    let out = git::run_git(&args, &input.worktree_path, timeout).await?;
    if out.timed_out {
        return Ok(PublishOutcome::Unknown);
    }
    if out.code != 0 {
        let combined = redact(
            format!("{}\n{}", out.stdout, out.stderr),
            &secrets,
        );
        if is_transport_failure(&combined) {
            return Ok(PublishOutcome::Unknown);
        }
        return Ok(PublishOutcome::Rejected {
            reason: classify_rejection(&combined),
        });
    }

    // 推后校验：ls-remote 观察远端目标分支 tip。
    let ls_args = [
        "-c",
        header.as_str(),
        "ls-remote",
        "origin",
        target_ref.as_str(),
    ];
    let ls = git::run_git(&ls_args, &input.repo_root, timeout).await?;
    if ls.timed_out || ls.code != 0 {
        // push 已成功但无法校验远端状态：必须按 Unknown 人工核对。
        return Ok(PublishOutcome::Unknown);
    }
    let observed = parse_ls_remote_sha(&ls.stdout, &target_ref);
    if observed.as_deref() == Some(local_head.as_str()) {
        Ok(PublishOutcome::Published {
            observed_head: local_head,
        })
    } else {
        Ok(PublishOutcome::Rejected {
            reason: RejectionReason::HeadMismatch {
                expected_local_head: local_head,
                observed_remote_head: observed,
            },
        })
    }
}
