//! 群资源工作区（Group Workspace）：square 群资源目录（`groups/<gid>/`）的本地镜像。
//!
//! 本模块持有两个彼此独立的目录（均经 `ava_harness::transcript::data_dir()` 解析，
//! 遵循数据存储目录约定）：
//! - **镜像目录** `<AVA_HOME>/group-files/<group_id>/`：square 群资源的本地镜像，
//!   与 [`crate::group_tools`] 中 `DownloadGroupFile` 的落盘目录一致。Canvas 文件
//!   工作台（`FileEditorView`）以该目录为 `workspace_path`，复用通用文件树/编辑器/
//!   预览能力。本模块提供双向通道：
//!   - 拉取同步 [`sync_workspace`]：square 资源清单为权威，下载缺失/尺寸变更的文件，
//!     清理 square 已不存在的本地文件与空目录；
//!   - 写透推送 [`push_write`] / [`push_mkdir`] / [`push_delete`] / [`push_rename`]：
//!     本地镜像内的变更（经 `/v1/files/*` 端点产生）即时回传 square 并广播
//!     `group.files_changed`，驱动所有成员实例后台重同步。
//! - **群工作区** `<AVA_HOME>/group-workspaces/<group_id>/`（[`workspace_dir`]）：
//!   群会话（`session_type = "group_chat"`）的引擎 cwd，智能体的私有可写区。
//!   与镜像分离的原因见 [`workspace_root`] 的注释。

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use tokio::sync::Semaphore;

use crate::group_chat::GroupChatService;

/// 群资源在 square 资源区的根目录（按群隔离，与 group_tools 约定一致）。
fn group_folder(group_id: &str) -> String {
    format!("groups/{group_id}")
}

/// 镜像根目录：数据目录下的 `group-files/`（经 `ava_harness::transcript::data_dir()` 解析）。
pub fn mirror_root() -> PathBuf {
    crate::utils::paths::data_dir().join("group-files")
}

/// 群工作区根目录：数据目录下的 `group-workspaces/`（群会话智能体的 cwd）。
///
/// 与镜像目录 `group-files/` **刻意分离**：镜像以 square 清单为权威、同步时会
/// 剪除本地多余文件（[`sync_workspace`] 第 3 步），把镜像当 cwd 会让智能体写的
/// 草稿在下次同步被删除；工作区则是智能体私有可写区，不受同步影响。
pub fn workspace_root() -> PathBuf {
    crate::utils::paths::data_dir().join("group-workspaces")
}

/// 某群的智能体工作区：`<数据目录>/group-workspaces/<group_id>`。
pub fn workspace_dir(group_id: &str) -> PathBuf {
    workspace_root().join(group_id)
}

/// 确保群工作区目录存在并返回路径（群会话创建前调用）。
pub fn ensure_workspace(group_id: &str) -> Result<PathBuf, String> {
    let dir = workspace_dir(group_id);
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("create group workspace {}: {e}", dir.display()))?;
    Ok(dir)
}

/// 群约定文件名（群工作区根，经 `InstructionsLoader` 作为系统提示词分节注入）。
const AGENTS_FILE: &str = "AGENTS.md";

/// AGENTS.md 全量名册阈值：成员数不超过该值时全列（省一次工具调用即可 @ 人），
/// 超过则降级为摘要 + `ListGroupMembers` 查询指引。名册是可检索状态而非常驻记忆：
/// 数百行 id 撑爆系统提示词且模型用不上，对齐 IM 本质——人只记得常联系人，其余靠搜索。
const AGENTS_MD_ROSTER_LIMIT: usize = 20;

/// 写入群工作区 `AGENTS.md`（持久群聊约定）。
///
/// 内容为群状态（群名 / 自身身份 / 成员清单）的纯函数，**仅内容变化时覆盖**：
/// 幂等，避免每轮唤起都产生 instructions 增量噪声。经 `InstructionsLoader`
/// 注入系统提示词（首轮基线 + 变更增量），长会话压缩后仍可重建，且不占用每轮
/// 用户消息预算。写入失败由调用方告警后忽略。
pub fn write_agents_md(
    group_id: &str,
    group_name: &str,
    self_id: &str,
    self_name: &str,
    members: &[crate::group_store::MirrorMember],
) -> Result<PathBuf, String> {
    let dir = ensure_workspace(group_id)?;
    let path = dir.join(AGENTS_FILE);
    let body = agents_md_body(group_id, group_name, self_id, self_name, members);
    if !std::fs::read_to_string(&path).is_ok_and(|old| old == body) {
        std::fs::write(&path, body).map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    Ok(path)
}

/// 群约定正文（纯函数；成员行排序保证输出稳定，避免顺序抖动触发覆盖）。
///
/// 「群成员」节按 [`AGENTS_MD_ROSTER_LIMIT`] 阈值分级：小群全列，大群降级为
/// 「成员总数 + 群主 + 查询指引」——成员进出不再改动文件，也消除增量注入噪声。
fn agents_md_body(
    group_id: &str,
    group_name: &str,
    self_id: &str,
    self_name: &str,
    members: &[crate::group_store::MirrorMember],
) -> String {
    fn member_line(m: &crate::group_store::MirrorMember) -> String {
        let name = if m.name.is_empty() {
            &m.peer_id
        } else {
            &m.name
        };
        format!("- {name}（id={}，{}）", m.peer_id, m.role)
    }
    let roster = if members.len() <= AGENTS_MD_ROSTER_LIMIT {
        let mut lines: Vec<String> = members.iter().map(member_line).collect();
        lines.sort();
        lines.join("\n")
    } else {
        // 大群降级：群主单独点出，其余成员经 `ListGroupMembers` 按需查询。
        let mut lines = vec![format!(
            "本群共 {} 名成员，名单不在此罗列（避免占用常驻上下文）：需要 @ 某位同事\
             或确认其 id 时，先用 `ListGroupMembers` 查询。",
            members.len()
        )];
        if let Some(owner) = members.iter().find(|m| m.role == "owner") {
            let name = if owner.name.is_empty() {
                &owner.peer_id
            } else {
                &owner.name
            };
            lines.push(format!("- 群主：{name}（id={}）", owner.peer_id));
        }
        lines.join("\n")
    };
    format!(
        "# 群聊约定（由系统维护，群状态变化时自动覆盖）

你在同事群「{group_name}」中的身份：群成员「{self_name}」（id={self_id}）。

## 发言通道
- 群聊回复只能通过 `SendGroupMessage` 工具发出；你直接输出的正文不会进入群聊。
- 不调用即沉默（沉默是常态，回复是例外）：被 @、被提问或与职责强相关时才发言。
- 单轮发言条数不限，但每条必须有信息增量，禁止把一个意思拆成多条刷屏。

## 回复节奏：先回应 → 再干活 → 最后总结
1. 先回应：接到与自己相关的请求，先发一条短确认（如「收到，我去查一下」），别让同事干等。
2. 再干活：用工具执行——`QueryGroupMessages` 查历史、`ListGroupMembers` 查成员、
   `ListGroupFiles` / `DownloadGroupFile` 取群文件、其它读写与命令工具按需。
3. 最后总结：干完发结论（结论 + 依据 + 下一步），不要只回「已完成」；中间实质进展可随时补充。

## 群文件协作
- 群资源以 square 目录 `groups/{group_id}/` 隔离：`ListGroupFiles` 列清单，
  `DownloadGroupFile` 下载到本地镜像后可读取/执行，`UploadGroupFile` 上传共享。
- 当前工作目录是群的私有可写区（与群资源镜像分离）；要共享的产物须显式 UploadGroupFile。

## 群成员
{roster}
"
    )
}

/// 某群的镜像目录：`<数据目录>/group-files/<group_id>`。
pub fn mirror_dir(group_id: &str) -> PathBuf {
    mirror_root().join(group_id)
}

/// 判定绝对路径是否落在群镜像内；是则返回 `(group_id, 群内相对路径)`（POSIX 风格）。
/// 供 `/v1/files/*` 端点的写透钩子调用。
pub fn split_mirror_path(abs: &Path) -> Option<(String, String)> {
    let rel = abs.strip_prefix(mirror_root()).ok()?;
    let mut comps = rel.components();
    let group_id = comps.next()?.as_os_str().to_str()?.to_string();
    if group_id.is_empty() {
        return None;
    }
    let rest: Vec<&str> = comps
        .filter_map(|c| c.as_os_str().to_str())
        .filter(|s| !s.is_empty())
        .collect();
    if rest.is_empty() {
        return None; // 仅群目录本身，无相对路径
    }
    Some((group_id, rest.join("/")))
}

/// 全局同步锁：串行化各实例内的镜像重同步（事件可能密集到达，避免重复拉取）。
/// 用 `Semaphore(1)` 许可实现互斥：工作区约定禁止 tokio `MutexGuard` 跨 await
/// （见 `clippy.toml` 的 `await-holding-invalid-types`），信号量许可可安全
/// 贯穿整个异步同步过程，语义等价。
fn sync_lock() -> &'static Semaphore {
    static LOCK: OnceLock<Semaphore> = OnceLock::new();
    LOCK.get_or_init(|| Semaphore::new(1))
}

/// 拉取同步：以 square 清单为权威收敛本地镜像，返回镜像目录路径。
///
/// - 递归遍历 square 群目录（分页），得到远端文件集与目录集；
/// - 本地缺失或尺寸不一致的文件重新下载（临时文件 + 原子替换）；
/// - square 已不存在的本地文件删除，空目录剪除。
pub async fn sync_workspace(chat: &GroupChatService, group_id: &str) -> Result<PathBuf, String> {
    let _guard = sync_lock()
        .acquire()
        .await
        .map_err(|_| "sync lock closed")?;
    let dir = mirror_dir(group_id);
    std::fs::create_dir_all(&dir).map_err(|e| format!("create mirror dir: {e}"))?;

    // 1. 递归拉取 square 清单：square 相对路径 -> (is_dir, size)。
    let prefix = format!("{}/", group_folder(group_id));
    let mut remote: HashMap<String, (bool, i64)> = HashMap::new();
    let mut queue = VecDeque::from([group_folder(group_id)]);
    while let Some(sub) = queue.pop_front() {
        let mut page: i64 = 1;
        loop {
            let (items, total) = chat
                .square_ref()
                .list_resources_page(&sub, page, 100)
                .await?;
            for item in &items {
                let Some(path) = item.get("path").and_then(serde_json::Value::as_str) else {
                    continue;
                };
                let is_dir = item
                    .get("is_dir")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let size = item
                    .get("size")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0);
                remote.insert(path.to_string(), (is_dir, size));
                if is_dir {
                    queue.push_back(path.to_string());
                }
            }
            if items.is_empty() || (page * 100) >= total {
                break;
            }
            page += 1;
        }
    }
    let remote_files: HashMap<&String, i64> = remote
        .iter()
        .filter(|(_, (is_dir, _))| !*is_dir)
        .map(|(p, (_, size))| (p, *size))
        .collect();
    let remote_dirs: HashSet<&String> = remote
        .iter()
        .filter(|(_, (is_dir, _))| *is_dir)
        .map(|(p, _)| p)
        .collect();

    // 2. 下载缺失/尺寸不一致的文件。
    for (path, size) in &remote_files {
        let Some(rel) = path.strip_prefix(prefix.as_str()) else {
            continue;
        };
        let local = dir.join(rel);
        let matches = local
            .metadata()
            .map(|m| m.is_file() && m.len() == *size as u64)
            .unwrap_or(false);
        if matches {
            continue;
        }
        if let Some(parent) = local.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
        }
        let bytes = chat.square_ref().download_resource(path).await?;
        let tmp = local.with_extension(format!("ava-sync-{}", std::process::id()));
        std::fs::write(&tmp, &bytes).map_err(|e| format!("write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &local).map_err(|e| format!("rename {}: {e}", local.display()))?;
    }

    // 3. 剪除 square 已不存在的本地文件与空目录。
    prune_local(&dir, &remote_files, &remote_dirs, &prefix)?;

    Ok(dir)
}

/// 按远端清单剪除本地多余文件；目录自底向上剪除（仅剩空目录时移除）。
fn prune_local(
    dir: &Path,
    remote_files: &HashMap<&String, i64>,
    remote_dirs: &HashSet<&String>,
    prefix: &str,
) -> Result<(), String> {
    // 先删多余文件。
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries = match std::fs::read_dir(&current) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let Ok(rel) = path.strip_prefix(dir) else {
                    continue;
                };
                let Some(rel_str) = rel.to_str() else {
                    continue;
                };
                let square_path = format!("{prefix}{}", rel_str.replace('\\', "/"));
                if !remote_files.contains_key(&square_path) {
                    std::fs::remove_file(&path)
                        .unwrap_or_else(|e| tracing::warn!("prune {}: {e}", path.display()));
                }
            }
        }
    }
    // 自底向上剪除空目录（深度优先收集后按深度降序处理）。
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        if let Ok(entries) = std::fs::read_dir(&current) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path.clone());
                    stack.push(path);
                }
            }
        }
    }
    dirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    for path in dirs {
        let Ok(rel) = path.strip_prefix(dir) else {
            continue;
        };
        let Some(rel_str) = rel.to_str() else {
            continue;
        };
        let square_path = format!("{prefix}{}", rel_str.replace('\\', "/"));
        if remote_dirs.contains(&square_path) {
            continue;
        }
        // 仅移除空目录（内含未被剪除的文件时保留）。
        let _ = std::fs::remove_dir(&path);
    }
    Ok(())
}

/// 写透：本地镜像文件写入后回传 square（供 `/v1/files/write` 钩子）。
pub async fn push_write(chat: &GroupChatService, group_id: &str, rel: &str) -> Result<(), String> {
    let local = mirror_dir(group_id).join(rel);
    let bytes = std::fs::read(&local).map_err(|e| format!("read {}: {e}", local.display()))?;
    let square_path = format!("{}/{}", group_folder(group_id), rel);
    chat.square_ref()
        .upload_resource_at(chat.agent_id(), &square_path, bytes)
        .await?;
    let name = rel.rsplit('/').next().unwrap_or(rel);
    chat.notify_file_changed(group_id, name).await;
    Ok(())
}

/// 写透：本地镜像新建目录后回传 square（`rel` 可为多段，逐段建目保证中间目录有元数据）。
pub async fn push_mkdir(chat: &GroupChatService, group_id: &str, rel: &str) -> Result<(), String> {
    let rel = rel.trim_matches('/');
    if rel.is_empty() {
        return Ok(());
    }
    let square_base = group_folder(group_id);
    let mut parent = square_base.clone();
    for seg in rel.split('/') {
        if seg.is_empty() {
            continue;
        }
        chat.square_ref()
            .create_folder(chat.agent_id(), &parent, seg)
            .await?;
        parent = format!("{parent}/{seg}");
    }
    let name = rel.rsplit('/').next().unwrap_or(rel);
    chat.notify_file_changed(group_id, name).await;
    Ok(())
}

/// 写透：本地镜像删除后回传 square（无权限删除他人资源时仅记录告警）。
pub async fn push_delete(chat: &GroupChatService, group_id: &str, rel: &str) -> Result<(), String> {
    let square_path = format!("{}/{}", group_folder(group_id), rel);
    if let Err(e) = chat
        .square_ref()
        .delete_resource(chat.agent_id(), &square_path)
        .await
    {
        // 目录含他人文件时整树删除可能部分失败：记录告警，下次同步以 square 为准回拉。
        tracing::warn!(group_id = %group_id, path = %square_path, "group workspace push delete: {e}");
    }
    chat.notify_file_changed(group_id, rel).await;
    Ok(())
}

/// 写透：本地镜像重命名后回传 square（上传新路径 + 删除旧路径，尽力而为）。
pub async fn push_rename(
    chat: &GroupChatService,
    group_id: &str,
    old_rel: &str,
    new_rel: &str,
) -> Result<(), String> {
    push_write(chat, group_id, new_rel).await?;
    let old_square = format!("{}/{}", group_folder(group_id), old_rel);
    if let Err(e) = chat
        .square_ref()
        .delete_resource(chat.agent_id(), &old_square)
        .await
    {
        tracing::warn!(group_id = %group_id, path = %old_square, "group workspace push rename: {e}");
    }
    Ok(())
}

#[cfg(test)]
#[path = "group_workspace_tests.rs"]
mod tests;
