//! 轮次改动记录器（一次 run 一个实例，对齐 dsh `TurnRecorder`）：run 开始拍
//! git 工作树快照（持久基线，跨 turn 复用）；文件工具执行前捕获目标文件内容
//! （每路径仅首次）；turn 结束即记录（对齐 dsh `agent/turn-stopping` 记录
//! 时机，早于 run 终态），run 终态降级为对账兜底。同 turn 的后续记录覆盖
//! 前值（store 按 turn_uuid 原位替换 + 新 seq），生成摘要与逐文件 diff 存入
//! [`ChangesStore`] 并返回 seq（宣告事件由 sink 发射）。装配了 sidecar 路径
//! 时（生产装配经 [`super::persist::sidecar_path`] 解析），记录后 append 到
//! sidecar JSONL 持久化，并在构造时先回灌历史（重启后 seq 续接不撞号）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::Value;
use tokio::task::JoinHandle;

use super::snapshot::{self, WorkspaceFileDiff, MAX_FILE_BYTES};
use super::store::{ChangeStatus, ChangesStore, WorkspaceChangedFile, WorkspaceChangesSummary};

/// 捕获的"执行前"内容（`ToolExecutionStart` 时读取）。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Capture {
    /// 文件当时不存在（本轮新建）。
    Absent,
    Text(String),
    Binary,
    /// 超过单侧内容上限，不读内容。
    Oversized,
}

/// 本轮改动记录器。`start` 拍基线，`capture` 于每个文件工具执行前调用，
/// `finish` 于 turn 收口 / run 终态调用（对齐 dsh 记录时机）。
pub(crate) struct TurnChangesRecorder {
    session_id: String,
    turn_uuid: String,
    cwd: PathBuf,
    store: Arc<ChangesStore>,
    /// 基线快照任务（run 开始 spawn；首次 finish 等待取用）。
    baseline_task: tokio::sync::Mutex<Option<JoinHandle<Option<String>>>>,
    /// 基线快照结果缓存（持久 OnceCell；跨 turn 的多次 finish 复用同一基线，
    /// finish 不消费——同 turn 覆盖语义依赖它）。
    baseline_tree: tokio::sync::OnceCell<Option<String>>,
    /// 每路径首次捕获的执行前内容（当前 turn 代；turn 收口 seal 后清零）。
    captures: Mutex<HashMap<PathBuf, Capture>>,
    /// turn 收口封存槽（TurnEnd 臂同步 seal，防下一 turn 的 capture 混入
    /// 随后异步执行的记录）。
    sealed: Mutex<Option<HashMap<PathBuf, Capture>>>,
    /// 记录收口串行锁（turn 收口任务与 run 终态对账可能并发）。
    finishing: tokio::sync::Mutex<()>,
    /// 上次成功记录后的工作树 tree id（对账跳过判定；非 git 路径恒 None）。
    last_recorded: Mutex<Option<String>>,
    /// sidecar 持久化路径（`None` = 不落盘，测试用）。
    sidecar: Option<PathBuf>,
    /// 临时目录（存快照临时 index；Drop 清理）。
    scratch_dir: PathBuf,
}

impl TurnChangesRecorder {
    pub(crate) fn new(
        store: Arc<ChangesStore>,
        session_id: String,
        turn_uuid: String,
        cwd: PathBuf,
        sidecar: Option<PathBuf>,
    ) -> Arc<Self> {
        // sidecar 历史回灌先行：seq 计数器水合到 sidecar max+1，重启后新记录
        // 续接不撞号（每会话每进程仅首次真正读盘）。
        store.ensure_loaded(&session_id, sidecar.as_deref());
        // 路径换算锚点统一 canonical 化：git（`rev-parse --show-toplevel`）与
        // `std::env::temp_dir`（Windows 下可能为 8.3 短路径）产出的路径形态与
        // 入参 cwd 可能不一致，strip_prefix 失配会导致 path/display 回退绝对
        // 路径、捕获补漏去重失效（同一文件重复列出）；canonical 化消除短路径
        // 与分隔符差异，Windows verbatim 前缀（`\\?\C:\...`）一并剥离。
        let cwd = canonical_path(&cwd);
        let scratch_dir = std::env::temp_dir().join(format!(
            "ava-turn-changes-{}",
            ava_harness::transcript::next_uuid()
        ));
        let _ = std::fs::create_dir_all(&scratch_dir);
        Arc::new(Self {
            session_id,
            turn_uuid,
            cwd,
            store,
            baseline_task: tokio::sync::Mutex::new(None),
            baseline_tree: tokio::sync::OnceCell::new(),
            captures: Mutex::new(HashMap::new()),
            sealed: Mutex::new(None),
            finishing: tokio::sync::Mutex::new(()),
            last_recorded: Mutex::new(None),
            sidecar,
            scratch_dir,
        })
    }

    /// 启动基线快照（run 开始调用；异步执行，不阻塞装配）。重复调用幂等。
    pub(crate) async fn start(self: &Arc<Self>) {
        let mut baseline = self.baseline_task.lock().await;
        if baseline.is_none() {
            let cwd = self.cwd.clone();
            let scratch = self.scratch_dir.clone();
            *baseline = Some(tokio::spawn(async move {
                snapshot::snapshot_tree(&cwd, &scratch).await
            }));
        }
    }

    /// 文件工具执行前捕获（同步；`ToolExecutionStart` 钩子调用）。仅识别
    /// `WriteFile` / `EditFile`，目标路径每轮首次出现时读取执行前内容。
    pub(crate) fn capture(&self, tool_name: &str, args: &Value) {
        let Some(raw) = mutation_path(tool_name, args) else {
            return;
        };
        // 相对路径按会话工作目录解析（工具参数可能是相对形式）。
        let path = if raw.is_absolute() {
            raw
        } else {
            self.cwd.join(raw)
        };
        let mut captures = self.lock_captures();
        if captures.contains_key(&path) {
            return;
        }
        let side = read_side(&path);
        captures.insert(path, side);
    }

    /// turn 收口封存（TurnEnd 臂同步调用）：把当前捕获缓冲移入封存槽，
    /// 使随后异步执行的记录只消费封存内容——引擎串行保证 seal 后不再有
    /// 本 turn 的捕获，下一 turn 的 capture 落入新缓冲（按 turn 分代）。
    pub(crate) fn seal_captures(&self) {
        let captures = std::mem::take(&mut *self.lock_captures());
        *self.sealed.lock().unwrap_or_else(PoisonError::into_inner) = Some(captures);
    }

    /// turn 收口 / run 终态对账记录（TurnEnd 与 `project_run_end` 两钩子共用；
    /// 对齐 dsh `agent/turn-stopping` + `turn/end` 双保险记录时机）：等待基线
    /// → 当前快照 → git 对比 + 捕获补漏 → 存储并返回 seq。无任何改动返回
    /// `None`；工作树与上次记录后一致且无待补捕获时跳过（同 turn 重复收口
    /// 与 run 终态对账不重发事件）。
    // 函数内 `finishing` 串行锁即「跨 await 持有异步锁」的串行语义（lint 归因
    // 于 await 点，只能函数级豁免）。
    #[allow(clippy::await_holding_invalid_type)]
    pub(crate) async fn finish(self: &Arc<Self>) -> Option<u64> {
        // 串行化并发收口（turn 收口任务与 run 终态对账可能重叠执行）。
        let _finishing = self.finishing.lock().await;
        // 持久基线：跨 turn 复用（同 turn 覆盖语义依赖）；未 start（无工具
        // 轮 / 测试）时首取补拍，等价于本轮起点。
        let baseline = self
            .baseline_tree
            .get_or_init(|| async {
                let handle = self.baseline_task.lock().await.take();
                match handle {
                    Some(handle) => handle.await.unwrap_or_else(|e| {
                        tracing::warn!("workspace-changes: baseline join failed: {e}");
                        None
                    }),
                    None => snapshot::snapshot_tree(&self.cwd, &self.scratch_dir).await,
                }
            })
            .await
            .clone();
        let after = snapshot::snapshot_tree(&self.cwd, &self.scratch_dir).await;
        // 取走封存 + 现存捕获（turn 收口先 seal；中断 run 直接消费现存）。
        let mut captures = self
            .sealed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .unwrap_or_default();
        captures.extend(self.lock_captures().drain());

        // 对账跳过：无待补捕获且工作树与上次记录后一致（后续 turn 无新改动，
        // git 忽略路径的改动不进 tree，须以捕获缓冲为准）。
        if captures.is_empty()
            && after.is_some()
            && self.lock_last_recorded().as_ref() == after.as_ref()
        {
            return None;
        }

        // git 覆盖面：快照对（含未跟踪、忽略之外的全部工作树文件）。
        let mut listed: Vec<Listed> = Vec::new();
        if let (Some(before_tree), Some(after_tree)) = (&baseline, &after) {
            let repo_root = repo_toplevel(&self.cwd)
                .await
                .unwrap_or_else(|| self.cwd.clone());
            for change in snapshot::diff_trees(&self.cwd, before_tree, after_tree).await {
                let absolute = repo_root.join(&change.path);
                // rename 时 before 侧读旧路径（diff 即新旧内容对比）。
                let before_path = change.old_path.as_deref().unwrap_or(&change.path);
                let (diff, status) = if change.binary {
                    let status = if change.old_path.is_some() {
                        ChangeStatus::Renamed
                    } else {
                        let had = snapshot::blob_exists(&self.cwd, before_tree, before_path).await;
                        let has = snapshot::blob_exists(&self.cwd, after_tree, &change.path).await;
                        match (had, has) {
                            (false, true) => ChangeStatus::Added,
                            (true, false) => ChangeStatus::Deleted,
                            _ => ChangeStatus::Modified,
                        }
                    };
                    (WorkspaceFileDiff::Binary, status)
                } else {
                    let before =
                        snapshot::SideText::read(&self.cwd, before_tree, before_path).await;
                    let after = snapshot::SideText::read(&self.cwd, after_tree, &change.path).await;
                    let status = match (&before, &after) {
                        // 两侧都读不到（如子模块 gitlink）不列噪音项。
                        (snapshot::SideText::Absent, snapshot::SideText::Absent) => continue,
                        _ if change.old_path.is_some() => ChangeStatus::Renamed,
                        (snapshot::SideText::Absent, _) => ChangeStatus::Added,
                        (_, snapshot::SideText::Absent) => ChangeStatus::Deleted,
                        _ => ChangeStatus::Modified,
                    };
                    let diff = match (&before, &after) {
                        (snapshot::SideText::Oversized, _) | (_, snapshot::SideText::Oversized) => {
                            WorkspaceFileDiff::Oversized
                        }
                        _ => WorkspaceFileDiff::Text {
                            before: !matches!(before, snapshot::SideText::Absent),
                            after: !matches!(after, snapshot::SideText::Absent),
                            hunks: side_hunks(&before, &after),
                        },
                    };
                    (diff, status)
                };
                let (added, deleted) = if change.binary {
                    (0, 0)
                } else {
                    (change.added, change.deleted)
                };
                let mut file = changed_file(
                    &self.cwd,
                    &absolute,
                    status,
                    change.old_path.clone(),
                    added,
                    deleted,
                );
                file = file.with_refusal(&diff);
                listed.push(Listed { file, diff });
            }
        }

        // 捕获补漏：git 快照覆盖不到的路径（忽略文件 / 非 git 目录 / git 缺失），
        // 与捕获的执行前内容对比；内容未变化的路径跳过。
        for (absolute, before) in captures {
            let key = path_key(&self.cwd, &absolute);
            if listed.iter().any(|l| l.file.path == key) {
                continue;
            }
            let after = read_side(&absolute);
            if after == before {
                continue;
            }
            let diff = match (&before, &after) {
                (Capture::Oversized, _) | (_, Capture::Oversized) => WorkspaceFileDiff::Oversized,
                (Capture::Binary, _) | (_, Capture::Binary) => WorkspaceFileDiff::Binary,
                _ => WorkspaceFileDiff::Text {
                    before: before != Capture::Absent,
                    after: after != Capture::Absent,
                    hunks: capture_hunks(&before, &after),
                },
            };
            // 捕获路径无从感知改名：按执行前后存在性推断（renamed 仅 git 路径）。
            let status = match (&before, &after) {
                (Capture::Absent, _) => ChangeStatus::Added,
                (_, Capture::Absent) => ChangeStatus::Deleted,
                _ => ChangeStatus::Modified,
            };
            let (added, deleted) = count_of(&before, &after);
            let file = changed_file(
                &self.cwd, &absolute, status, /*old_path*/ None, added, deleted,
            )
            .with_refusal(&diff);
            listed.push(Listed { file, diff });
        }

        if listed.is_empty() {
            return None;
        }

        // 排序：工作区外的文件排最前，其余按展示路径字典序（确定性）。
        listed.sort_by(|a, b| {
            let outside = |l: &Listed| Path::new(&l.file.path).is_absolute();
            outside(b)
                .cmp(&outside(a))
                .then_with(|| a.file.display.cmp(&b.file.display))
        });
        let total = listed.len();
        let added = listed.iter().map(|l| l.file.added).sum();
        let deleted = listed.iter().map(|l| l.file.deleted).sum();
        // 展开上限走运行配置（P3.2）：超出仅计数，total 仍为完整数。
        let kept: Vec<Listed> = listed
            .into_iter()
            .take(self.store.limits().max_files)
            .collect();
        let summary = WorkspaceChangesSummary {
            seq: 0, // store.record 回填
            turn_uuid: self.turn_uuid.clone(),
            files: kept.iter().map(|l| l.file.clone()).collect(),
            total,
            added,
            deleted,
        };
        let diffs = kept.into_iter().map(|l| l.diff).collect();
        let record = self.store.record(&self.session_id, summary, diffs);
        // sidecar 镜像 append（Phase 4）：失败不阻塞记录主流程；容量上限随
        // store 限额（压实用）。
        if let Some(sidecar) = &self.sidecar {
            super::persist::append_record(
                sidecar,
                &record,
                self.store.limits().max_records_per_session,
            );
        }
        // 登记记录后的工作树（对账跳过判定依据；非 git 路径 after 为 None 不登记）。
        if let Some(tree) = after {
            *self.lock_last_recorded() = Some(tree);
        }
        Some(record.seq)
    }

    fn lock_captures(&self) -> MutexGuard<'_, HashMap<PathBuf, Capture>> {
        self.captures.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_last_recorded(&self) -> MutexGuard<'_, Option<String>> {
        self.last_recorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for TurnChangesRecorder {
    fn drop(&mut self) {
        // 快照临时目录随 recorder 释放清理（run 作用域轮换丢弃 recorder；进行
        // 中的 finish 任务持有 Arc 克隆，drop 延迟至任务结束后执行）。
        let _ = std::fs::remove_dir_all(&self.scratch_dir);
    }
}

/// 一个列入摘要的改动文件及其 diff。
struct Listed {
    file: WorkspaceChangedFile,
    diff: WorkspaceFileDiff,
}

/// 解析文件修改工具的目标路径（wire 名与参数名对齐 ava-toolkit 注册面）。
fn mutation_path(tool_name: &str, args: &Value) -> Option<PathBuf> {
    if !matches!(tool_name, "WriteFile" | "EditFile") {
        return None;
    }
    let raw = args.get("path")?.as_str()?;
    if raw.trim().is_empty() {
        return None;
    }
    Some(raw.trim().to_string().into())
}

/// 读一个路径的当前内容为捕获侧。
fn read_side(path: &Path) -> Capture {
    match std::fs::metadata(path) {
        Ok(meta) if meta.len() as usize > MAX_FILE_BYTES => return Capture::Oversized,
        Ok(_) => {}
        Err(_) => return Capture::Absent,
    }
    match std::fs::read(path) {
        Ok(bytes) if snapshot::looks_binary(&bytes) => Capture::Binary,
        Ok(bytes) => Capture::Text(String::from_utf8_lossy(&bytes).into_owned()),
        Err(_) => Capture::Absent,
    }
}

/// 由捕获对计算增删行数（二进制 / 超限不出行数）。
fn count_of(before: &Capture, after: &Capture) -> (u64, u64) {
    match (before, after) {
        (Capture::Text(b), Capture::Text(a)) => snapshot::count_changes(Some(b), Some(a)),
        (Capture::Text(b), Capture::Absent) => snapshot::count_changes(Some(b), None),
        (Capture::Absent, Capture::Text(a)) => snapshot::count_changes(None, Some(a)),
        _ => (0, 0),
    }
}

fn side_hunks(
    before: &snapshot::SideText,
    after: &snapshot::SideText,
) -> Vec<super::snapshot::DiffHunk> {
    fn text(side: &snapshot::SideText) -> Option<&str> {
        match side {
            snapshot::SideText::Text(text) => Some(text.as_str()),
            _ => None,
        }
    }
    snapshot::text_hunks(text(before).unwrap_or(""), text(after).unwrap_or(""))
}

fn capture_hunks(before: &Capture, after: &Capture) -> Vec<super::snapshot::DiffHunk> {
    fn text(side: &Capture) -> Option<&str> {
        match side {
            Capture::Text(text) => Some(text.as_str()),
            _ => None,
        }
    }
    snapshot::text_hunks(text(before).unwrap_or(""), text(after).unwrap_or(""))
}

/// 相对 cwd 的 posix 路径键（工作区外为绝对路径）；摘要列表与补漏去重共用。
fn path_key(cwd: &Path, absolute: &Path) -> String {
    match absolute.strip_prefix(cwd) {
        Ok(rel) => to_posix(rel),
        Err(_) => to_posix(absolute),
    }
}

/// 列表项构造：相对 cwd 的 posix 路径 + 展示路径（home 缩写）+ 变更类型。
/// 拒绝形态标记（binary / oversized）由 [`WorkspaceChangedFile::with_refusal`] 统一处理。
fn changed_file(
    cwd: &Path,
    absolute: &Path,
    status: ChangeStatus,
    old_path: Option<String>,
    added: u64,
    deleted: u64,
) -> WorkspaceChangedFile {
    let rel = absolute.strip_prefix(cwd).ok();
    let path = path_key(cwd, absolute);
    let display = match (rel, home_dir()) {
        (Some(_), _) => path.clone(),
        (None, Some(home)) => absolute
            .strip_prefix(&home)
            .map(|rest| format!("~{}", to_posix(rest)))
            .unwrap_or_else(|_| path.clone()),
        (None, None) => path.clone(),
    };
    WorkspaceChangedFile {
        path,
        display,
        status,
        old_path,
        added,
        deleted,
        binary: false,
        oversized: false,
    }
}

impl WorkspaceChangedFile {
    /// diff 为拒绝形态（二进制 / 超限）时列表项不出行数，改打标记。
    fn with_refusal(mut self, diff: &WorkspaceFileDiff) -> Self {
        match diff {
            WorkspaceFileDiff::Binary => {
                self.binary = true;
                self.added = 0;
                self.deleted = 0;
            }
            WorkspaceFileDiff::Oversized => {
                self.oversized = true;
                self.added = 0;
                self.deleted = 0;
            }
            WorkspaceFileDiff::Text { .. } => {}
        }
        self
    }
}

/// git 仓库根（路径换算锚点；非仓库 / 失败回退 cwd）。
async fn repo_toplevel(cwd: &Path) -> Option<PathBuf> {
    crate::git::run_git(&cwd.to_path_buf(), &["rev-parse", "--show-toplevel"])
        .await
        .ok()
        .map(|out| PathBuf::from(out.trim()))
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| canonical_path(&p))
}

/// canonical 绝对路径：解析 8.3 短路径与符号链接，剥离 Windows verbatim 前缀
/// （`\\?\C:\...`）；目标不存在等失败场景回退原路径。
fn canonical_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path)
        .map(|p| {
            PathBuf::from(ava_harness::transcript::strip_verbatim_prefix(&p.to_string_lossy()))
        })
        .unwrap_or_else(|_| path.to_path_buf())
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

/// 路径转 posix 分隔（Windows 下展示统一斜杠）。
fn to_posix(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
#[path = "recorder_tests.rs"]
mod tests;
