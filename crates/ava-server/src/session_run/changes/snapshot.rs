//! git 工作树快照与对比：临时 index（`GIT_INDEX_FILE`）拍快照，不触碰真实
//! index；`diff-tree --numstat` 列改动文件；`cat-file` 读快照侧内容供按需 diff。
//! git 不可用 / 非 git 仓库时快照为 `None`，本轮退化为仅文件工具捕获对比。

use std::path::Path;

use serde::{Deserialize, Serialize};

/// 快照单侧内容上限：超过即拒绝读文本（对齐 dsh `maxFileBytes`）。
pub(crate) const MAX_FILE_BYTES: usize = 512 * 1024;

/// `diff-tree` 列出的一个改动文件（行数来自 numstat；二进制文件两者为 `-`）。
/// rename 检测开启（`-M`）：改名文件 `path` 为新路径、`old_path` 为原路径。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TreeChange {
    pub path: String,
    /// 原路径（仅改名文件；numstat 形如 `old => new` 或 `dir/{old => new}/ext`）。
    pub old_path: Option<String>,
    pub added: u64,
    pub deleted: u64,
    pub binary: bool,
}

/// 一个文件的轮前后对比（HTTP `.../diff` 响应形状，前端契约；反序列化供
/// sidecar 持久化回灌）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkspaceFileDiff {
    /// 文本对比：`before`/`after` 为该侧文件是否存在（新建/删除提示用），
    /// hunks 为上下文 3 行的 unified 分段，行首带 `+`/`-`/空格前缀。
    Text {
        before: bool,
        after: bool,
        hunks: Vec<DiffHunk>,
    },
    /// 二进制（git 报告或内容含 NUL），不出内容。
    Binary,
    /// 任一侧超过 [`MAX_FILE_BYTES`]，不出内容。
    Oversized,
}

/// 一个 unified diff 分段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffHunk {
    pub old_start: u32,
    pub new_start: u32,
    /// 分段体（含上下文行），每行 `+`/`-`/空格前缀。
    pub lines: Vec<String>,
}

/// 在 `cwd` 下执行 git 命令；`envs` 注入附加环境变量（快照用
/// `GIT_INDEX_FILE`）。非 git 仓库不特殊处理（调用方先判定）。
async fn run_git_env(
    cwd: &Path,
    args: &[&str],
    envs: &[(&str, &std::ffi::OsStr)],
) -> Result<String, String> {
    let mut cmd = tokio::process::Command::new(if cfg!(windows) { "git.exe" } else { "git" });
    cmd.args(args).current_dir(cwd);
    for (key, value) in envs {
        cmd.env(key, value);
    }
    let output = cmd
        .output()
        .await
        .map_err(|e| format!("failed to run git: {e}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// `cwd` 是否位于 git 仓库内（对齐 `git.rs::is_repo`）。
pub(crate) async fn is_repo(cwd: &Path) -> bool {
    crate::git::run_git(&cwd.to_path_buf(), &["rev-parse", "--git-dir"])
        .await
        .map(|out| !out.trim().is_empty())
        .unwrap_or(false)
}

/// 拍当前工作树快照（含未跟踪文件，遵循 .gitignore）：空临时 index +
/// `git add -A` + `git write-tree`，返回 tree id。非 git 仓库或 git 失败返回
/// `None`（失败原因仅告警，不阻塞本轮记录）。`scratch_dir` 存放临时 index。
pub(crate) async fn snapshot_tree(cwd: &Path, scratch_dir: &Path) -> Option<String> {
    if !is_repo(cwd).await {
        return None;
    }
    let index = scratch_dir.join("snapshot-index");
    let index_str = index.as_os_str();
    let envs = [("GIT_INDEX_FILE", index_str)];
    let result = async {
        run_git_env(cwd, &["read-tree", "--empty"], &envs).await?;
        run_git_env(cwd, &["add", "-A", "--", "."], &envs).await?;
        run_git_env(cwd, &["write-tree"], &envs).await
    }
    .await;
    match result {
        Ok(tree) => Some(tree.trim().to_string()),
        Err(err) => {
            tracing::warn!("workspace-changes: snapshot failed: {err}");
            None
        }
    }
}

/// 对比两棵快照树，按 numstat（开 rename 检测）列出改动文件（`-` 行数 →
/// 二进制；rename 路径折叠形式还原为新旧两个路径）。
pub(crate) async fn diff_trees(cwd: &Path, before: &str, after: &str) -> Vec<TreeChange> {
    let out = match run_git_env(
        cwd,
        &["diff-tree", "-r", "-M", "--numstat", before, after],
        &[],
    )
    .await
    {
        Ok(out) => out,
        Err(err) => {
            tracing::warn!("workspace-changes: diff-tree failed: {err}");
            return Vec::new();
        }
    };
    out.lines()
        .filter_map(|line| {
            // numstat 行：`added\tdeleted\tpath`（二进制行数为 `-`；rename 的
            // path 为折叠形式）。
            let mut parts = line.splitn(3, '\t');
            let added = parts.next()?;
            let deleted = parts.next()?;
            let path = parts.next()?;
            let path = path.trim_matches('"');
            if path.is_empty() {
                return None;
            }
            let binary = added == "-" || deleted == "-";
            let (path, old_path) = match split_rename(path) {
                Some((old, new)) => (new, Some(old)),
                None => (path.to_string(), None),
            };
            Some(TreeChange {
                path,
                old_path,
                added: added.parse().unwrap_or(0),
                deleted: deleted.parse().unwrap_or(0),
                binary,
            })
        })
        .collect()
}

/// 还原 numstat 的 rename 折叠路径为 `(旧路径, 新路径)`：无公共前后缀时为
/// `old => new`，有公共前后缀时折叠为 `prefix/{old => new}/suffix`。
fn split_rename(field: &str) -> Option<(String, String)> {
    let (left, right) = field.split_once(" => ")?;
    let (prefix, old) = match left.rfind('{') {
        Some(i) => (&left[..i], &left[i + 1..]),
        None => ("", left),
    };
    let (new, suffix) = match right.find('}') {
        Some(i) => (&right[..i], &right[i + 1..]),
        None => (right, ""),
    };
    Some((
        format!("{prefix}{old}{suffix}"),
        format!("{prefix}{new}{suffix}"),
    ))
}

/// 读快照树中一个文件的内容：先 `cat-file -s` 查大小（超限拒绝），再读文本。
/// 文件不存在返回 `Ok(None)`。
pub(crate) async fn blob_text(
    cwd: &Path,
    tree: &str,
    path: &str,
) -> Result<Option<String>, String> {
    let spec = format!("{tree}:{path}");
    let size = match run_git_env(cwd, &["cat-file", "-s", &spec], &[]).await {
        Ok(size) => size.trim().parse::<usize>().unwrap_or(0),
        // 文件在该侧不存在。
        Err(_) => return Ok(None),
    };
    if size > MAX_FILE_BYTES {
        return Err("oversized".to_string());
    }
    let text = run_git_env(cwd, &["cat-file", "blob", &spec], &[]).await?;
    Ok(Some(text))
}

/// 快照树中文件是否存在（`cat-file -e` 退出码；二进制文件不出内容时用于
/// added/modified/deleted 推断）。
pub(crate) async fn blob_exists(cwd: &Path, tree: &str, path: &str) -> bool {
    let spec = format!("{tree}:{path}");
    run_git_env(cwd, &["cat-file", "-e", &spec], &[])
        .await
        .is_ok()
}

/// 快照侧内容：存在（文本）/ 不存在 / 超限。
pub(crate) enum SideText {
    Text(String),
    Absent,
    Oversized,
}

impl SideText {
    /// 读快照侧（oversize 转标记），供 diff 计算统一消费。
    pub(crate) async fn read(cwd: &Path, tree: &str, path: &str) -> Self {
        match blob_text(cwd, tree, path).await {
            Ok(Some(text)) => Self::Text(text),
            Ok(None) => Self::Absent,
            Err(_) => Self::Oversized,
        }
    }
}

/// 行级对比：上下文 3 行的 unified 分段（行序 = 文件序）。两侧全等返回空。
pub(crate) fn text_hunks(before: &str, after: &str) -> Vec<DiffHunk> {
    use similar::TextDiff;
    let diff = TextDiff::from_lines(before, after);
    let mut hunks = Vec::new();
    for group in diff.grouped_ops(3) {
        let mut lines = Vec::new();
        let (mut old_start, mut new_start) = (0u32, 0u32);
        for op in &group {
            if old_start == 0 && !op.old_range().is_empty() {
                old_start = op.old_range().start as u32 + 1;
            }
            if new_start == 0 && !op.new_range().is_empty() {
                new_start = op.new_range().start as u32 + 1;
            }
            for change in diff.iter_changes(op) {
                let tag = match change.tag() {
                    similar::ChangeTag::Insert => "+",
                    similar::ChangeTag::Delete => "-",
                    similar::ChangeTag::Equal => " ",
                };
                lines.push(format!("{tag}{}", change.value()));
            }
        }
        hunks.push(DiffHunk {
            old_start,
            new_start,
            lines,
        });
    }
    hunks
}

/// 两侧文本的增删行数（对齐 numstat 口径）。
pub(crate) fn count_changes(before: Option<&str>, after: Option<&str>) -> (u64, u64) {
    use similar::{ChangeTag, TextDiff};
    let diff = TextDiff::from_lines(before.unwrap_or(""), after.unwrap_or(""));
    let mut added = 0u64;
    let mut deleted = 0u64;
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => deleted += 1,
            ChangeTag::Equal => {}
        }
    }
    (added, deleted)
}

/// 内容是否为二进制（含 NUL 字节，对齐 git 启发式）。
pub(crate) fn looks_binary(bytes: &[u8]) -> bool {
    bytes.contains(&0)
}
