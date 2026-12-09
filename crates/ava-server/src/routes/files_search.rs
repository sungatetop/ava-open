//! 工作区文件搜索端点（`GET /v1/files/search`）。
//!
//! 聊天输入框 `#` 文件/文件夹 mention 候选的数据源：递归遍历工作区（跳过
//! 依赖产物 / VCS / IDE 配置等排除目录），按名称做大小写不敏感的子序列
//! 模糊匹配，返回 file/directory 候选（目录优先，条数受限）。

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use crate::SharedState;
use ava_server::middleware::Identity;

/// 搜索返回的最大候选数。
pub const MAX_SEARCH_RESULTS: usize = 50;

/// 递归遍历的深度上限：防止超深目录树拖垮搜索。
const MAX_DEPTH: usize = 12;

/// 递归遍历访问的目录数上限：兜底超大工作区的遍历成本。
const MAX_VISITED_DIRS: usize = 20_000;

/// 递归遍历时跳过的目录名（依赖产物 / VCS / IDE 配置等，与 mention 无关）。
const EXCLUDED_DIRS: &[&str] = &[
    ".git",
    ".svn",
    ".hg",
    "node_modules",
    "target",
    "dist",
    "build",
    ".ava",
    ".next",
    "__pycache__",
    ".venv",
    "venv",
    ".idea",
    ".vscode",
];

/// 搜索候选条目（形态对齐 files/list 的 FileEntry：name/type/path）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileSearchEntry {
    /// 文件/目录名（不含路径）。
    pub name: String,
    /// `"directory"` 或 `"file"`。
    pub r#type: &'static str,
    /// 相对工作区根的 `/` 分隔路径。
    pub path: String,
}

/// 大小写不敏感的子序列匹配：query 的字符按序出现在 name 中即命中。
fn fuzzy_matches(query: &str, name: &str) -> bool {
    let q: Vec<char> = query.to_lowercase().chars().collect();
    if q.is_empty() {
        return true;
    }
    let mut qi = 0;
    for c in name.to_lowercase().chars() {
        if qi < q.len() && c == q[qi] {
            qi += 1;
        }
    }
    qi == q.len()
}

/// 相对路径标准化为 `/` 分隔（Windows 下 `strip_prefix` 得到 `\` 分隔）。
fn rel_path_of(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    Some(
        rel.components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/"),
    )
}

fn entry_of(root: &Path, path: &Path, is_dir: bool) -> Option<FileSearchEntry> {
    let name = path.file_name()?.to_string_lossy().to_string();
    Some(FileSearchEntry {
        name,
        r#type: if is_dir { "directory" } else { "file" },
        path: rel_path_of(root, path)?,
    })
}

/// 候选排序：目录优先，再按相对路径字典序（确定性输出）。
fn sort_entries(entries: &mut [FileSearchEntry]) {
    entries.sort_by(|a, b| {
        let a_dir = a.r#type == "directory";
        let b_dir = b.r#type == "directory";
        b_dir.cmp(&a_dir).then(a.path.cmp(&b.path))
    });
}

/// 在工作区内搜索文件/目录候选。
/// - `query` 为空：返回根目录直接子项；
/// - 非空：递归遍历（跳过排除目录、深度与访问数受限），按名称子序列匹配。
///
/// 返回路径为相对工作区根的 `/` 分隔路径；目录优先，最多 `max_results` 条。
pub fn search_workspace(root: &Path, query: &str, max_results: usize) -> Vec<FileSearchEntry> {
    let query = query.trim();
    if query.is_empty() {
        let Ok(read_dir) = std::fs::read_dir(root) else {
            return Vec::new();
        };
        let mut entries: Vec<FileSearchEntry> = read_dir
            .flatten()
            .filter_map(|e| {
                let is_dir = e.file_type().map(|t| t.is_dir()).ok()?;
                entry_of(root, &e.path(), is_dir)
            })
            .collect();
        sort_entries(&mut entries);
        entries.truncate(max_results);
        return entries;
    }

    let mut out: Vec<FileSearchEntry> = Vec::new();
    let mut visited = 0usize;
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        visited += 1;
        if visited > MAX_VISITED_DIRS {
            break;
        }
        let Ok(read_dir) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read_dir.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let is_dir = file_type.is_dir();
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if is_dir {
                if EXCLUDED_DIRS.contains(&name.as_str()) {
                    continue;
                }
                if depth < MAX_DEPTH {
                    stack.push((path.clone(), depth + 1));
                }
            }
            if out.len() < max_results * 4 && fuzzy_matches(query, &name) {
                if let Some(e) = entry_of(root, &path, is_dir) {
                    out.push(e);
                }
            }
        }
    }
    sort_entries(&mut out);
    out.truncate(max_results);
    out
}

/// GET /v1/files/search?query=...&workspace_path=...
/// 工作区文件/目录候选搜索（`#` 文件 mention 弹层的数据源）。
async fn files_search(
    State(state): State<SharedState>,
    identity: Identity,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let query = q
        .get("query")
        .map(std::string::String::as_str)
        .unwrap_or("");
    let root = super::files::resolve_workspace_root(
        &state,
        identity.partition(),
        q.get("workspace_path").map(std::string::String::as_str),
    )
    .await?;
    let entries = search_workspace(&root, query, MAX_SEARCH_RESULTS);
    Ok(Json(json!({ "query": query, "entries": entries })))
}

/// 文件搜索端点路由。
pub fn router() -> Router<SharedState> {
    Router::new().route("/v1/files/search", get(files_search))
}

#[cfg(test)]
#[path = "files_search_tests.rs"]
mod tests;
