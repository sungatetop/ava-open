//! 工作流 run 落盘：程序快照（`program.json`）/ 终态（`state.json`）/ 列表 / GC。
//!
//! 目录约定（对齐设计文档 §8 与 `project_rules.md` §4.3）：
//! `<project-dir>/workflow/runs/<runId>/{program.json,journal.jsonl,state.json}`，
//! journal 由 `FileJournalStore` 持有，同目录平级。

use std::path::{Path, PathBuf};

use ava_workflow::WorkflowProgram;

use super::state::RunState;

/// 单个工作区的 run 存储根：`<project-dir>/workflow/runs/`。
#[derive(Debug, Clone)]
pub struct RunStore {
    root: PathBuf,
}

impl RunStore {
    /// 按用户分区与工作空间解析存储根（项目目录指纹与 transcript 一致）。
    pub fn for_workspace(
        partition: &ava_harness::transcript::UserPartition,
        workspace: &Path,
    ) -> Self {
        let workspace = ava_harness::transcript::canonical_workspace_root(workspace);
        let project = ava_harness::transcript::SessionStore::in_partition(partition, &workspace)
            .map(|store| store.store_dir)
            .unwrap_or_else(|_| partition.projects());
        Self {
            root: project.join("workflow").join("runs"),
        }
    }

    /// 存储根路径（`FileJournalStore` 使用）。
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn run_dir(&self, run_id: &str) -> Option<PathBuf> {
        if run_id.is_empty() || run_id.contains(['/', '\\']) || run_id.contains("..") {
            tracing::error!(run_id = %run_id, "invalid run_id for workflow path");
            return None;
        }
        Some(self.root.join(run_id))
    }

    /// 程序快照落盘（best-effort；供 resume 与审计）。
    pub fn write_program(&self, run_id: &str, program: &WorkflowProgram) {
        let Some(dir) = self.run_dir(run_id) else {
            return;
        };
        let path = dir.join("program.json");
        let result = serde_json::to_vec_pretty(program)
            .map_err(|e| e.to_string())
            .and_then(|bytes| {
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                std::fs::write(&path, bytes).map_err(|e| e.to_string())
            });
        if let Err(error) = result {
            tracing::error!(run_id = %run_id, error = %error, "failed to write workflow program snapshot");
        }
    }

    pub fn read_program(&self, run_id: &str) -> Option<WorkflowProgram> {
        let path = self.run_dir(run_id)?.join("program.json");
        let bytes = std::fs::read(path).ok()?;
        match serde_json::from_slice(&bytes) {
            Ok(program) => Some(program),
            Err(error) => {
                tracing::error!(run_id = %run_id, error = %error, "failed to parse workflow program snapshot");
                None
            }
        }
    }

    /// 终态 `state.json`（tmp + rename 原子写，best-effort）。
    pub fn write_state(&self, run_id: &str, state: &RunState) {
        let Some(dir) = self.run_dir(run_id) else {
            return;
        };
        let path = dir.join("state.json");
        let tmp = dir.join("state.json.tmp");
        let result = serde_json::to_vec_pretty(state)
            .map_err(|e| e.to_string())
            .and_then(|bytes| {
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                std::fs::write(&tmp, bytes).map_err(|e| e.to_string())
            })
            .and_then(|()| std::fs::rename(&tmp, &path).map_err(|e| e.to_string()));
        if let Err(error) = result {
            tracing::error!(run_id = %run_id, error = %error, "failed to write workflow run state");
        }
    }

    pub fn read_state(&self, run_id: &str) -> Option<RunState> {
        let path = self.run_dir(run_id)?.join("state.json");
        let bytes = std::fs::read(path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// 磁盘上的全部终态 run（按开始时间倒序）。
    pub fn list_states(&self) -> Vec<RunState> {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut states: Vec<RunState> = entries
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|entry| self.read_state(&entry.file_name().to_string_lossy()))
            .collect();
        states.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        states
    }

    /// GC：仅保留最近 `keep` 个 run 目录，跳过指定 run（如刚启动的当前 run）。
    ///
    /// 排序键为终态 `updated_at`（新→旧）；无终态的 run（中途崩溃/被 kill 且未落盘）
    /// 视为最旧，优先清理。
    pub fn gc(&self, keep: usize, skip_run_id: &str) {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return;
        };
        let mut dirs: Vec<(PathBuf, String)> = entries
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
            .map(|entry| {
                let name = entry.file_name().to_string_lossy().to_string();
                let key = self
                    .read_state(&name)
                    .map(|state| state.updated_at)
                    .unwrap_or_default();
                (entry.path(), key)
            })
            .filter(|(path, _)| {
                path.file_name()
                    .is_none_or(|name| name.to_string_lossy() != skip_run_id)
            })
            .collect();
        if dirs.len() <= keep {
            return;
        }
        dirs.sort_by(|a, b| b.1.cmp(&a.1));
        for (path, _) in dirs.into_iter().skip(keep) {
            if let Err(error) = std::fs::remove_dir_all(&path) {
                tracing::error!(path = %path.display(), error = %error, "failed to remove old workflow run");
            }
        }
    }
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
