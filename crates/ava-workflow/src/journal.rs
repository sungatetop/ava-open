//! journal：agent 调用记录与断点重放。
//!
//! 每条记录含调用 key（`sha256(展开后 prompt + 决策相关参数)`，展示字段 label/phase 剔除）
//! 与结果。重放时按 key 匹配缓存结果；key 失配（程序/参数变更）即截断后续记录全量重跑。

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::model::{AgentRunParams, AgentRunResult};
use crate::ports::BoxFuture;

/// journal 持久化端口：追加写 + 整体重写（分歧截断）。
pub trait JournalStore: Send + Sync {
    /// 读取一个 run 的全部 journal 条目（按写入顺序）。
    fn read<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Vec<JournalEntry>>;
    /// 追加一条记录。
    fn append<'a>(&'a self, run_id: &'a str, entry: JournalEntry) -> BoxFuture<'a, ()>;
    /// 用给定内容整体重写 journal（用于 key 失配后的截断：保留已消费条目，丢弃其余）。
    fn rewrite<'a>(&'a self, run_id: &'a str, entries: Vec<JournalEntry>) -> BoxFuture<'a, ()>;
}

/// 一条 agent 调用记录。`seq` 为当前 run 内的调用序号（从 0 递增）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalEntry {
    pub key: String,
    pub seq: u64,
    pub result: AgentRunResult,
}

/// 计算调用 key：`sha256(规范 JSON{prompt, agent_type, model, max_tokens, max_turns,
/// structured_output, isolation})`。label / phase 为展示字段，不参与 key。
pub fn agent_call_key(params: &AgentRunParams) -> String {
    let canonical = serde_json::json!({
        "prompt": params.prompt,
        "agent_type": params.agent_type,
        "model": params.model,
        "max_tokens": params.max_tokens,
        "max_turns": params.max_turns,
        "structured_output": params.structured_output,
        "isolation": params.isolation,
    });
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    let digest = Sha256::digest(&bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// 内存实现：测试与纯内存宿主使用。
#[derive(Default)]
pub struct InMemoryJournalStore {
    runs: Mutex<HashMap<String, Vec<JournalEntry>>>,
}

impl InMemoryJournalStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl JournalStore for InMemoryJournalStore {
    fn read<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Vec<JournalEntry>> {
        Box::pin(async move {
            match self.runs.lock() {
                Ok(runs) => runs.get(run_id).cloned().unwrap_or_default(),
                Err(_) => Vec::new(),
            }
        })
    }

    fn append<'a>(&'a self, run_id: &'a str, entry: JournalEntry) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Ok(mut runs) = self.runs.lock() {
                runs.entry(run_id.to_string()).or_default().push(entry);
            }
        })
    }

    fn rewrite<'a>(&'a self, run_id: &'a str, entries: Vec<JournalEntry>) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Ok(mut runs) = self.runs.lock() {
                runs.insert(run_id.to_string(), entries);
            }
        })
    }
}

/// 文件实现：`<root>/<run_id>/journal.jsonl`（JSONL 追加写；重写走 tmp+rename 原子替换）。
///
/// 路径安全：run_id 禁止为空、含路径分隔符或 `..`（§4.6）。IO 为 best-effort
/// （失败记 tracing 日志：读返回空、写跳过），与内存实现容错语义一致；单条追加为
/// 微秒级小写入，采用同步 IO 以保持依赖最小化（不扩展 tokio feature）。
pub struct FileJournalStore {
    root: PathBuf,
}

impl FileJournalStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn run_file(&self, run_id: &str) -> Option<PathBuf> {
        if run_id.is_empty() || run_id.contains(['/', '\\']) || run_id.contains("..") {
            tracing::error!(run_id = %run_id, "invalid run_id for journal path");
            return None;
        }
        Some(self.root.join(run_id).join("journal.jsonl"))
    }
}

impl JournalStore for FileJournalStore {
    fn read<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Vec<JournalEntry>> {
        Box::pin(async move {
            let Some(path) = self.run_file(run_id) else {
                return Vec::new();
            };
            let content = match std::fs::read_to_string(&path) {
                Ok(content) => content,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
                Err(error) => {
                    tracing::error!(run_id = %run_id, %error, "failed to read journal file");
                    return Vec::new();
                }
            };
            content
                .lines()
                .filter(|line| !line.trim().is_empty())
                .filter_map(|line| match serde_json::from_str(line) {
                    Ok(entry) => Some(entry),
                    Err(error) => {
                        tracing::error!(run_id = %run_id, %error, "skipping corrupt journal line");
                        None
                    }
                })
                .collect()
        })
    }

    fn append<'a>(&'a self, run_id: &'a str, entry: JournalEntry) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let Some(path) = self.run_file(run_id) else {
                return;
            };
            let mut line = match serde_json::to_string(&entry) {
                Ok(line) => line,
                Err(error) => {
                    tracing::error!(run_id = %run_id, %error, "failed to serialize journal entry");
                    return;
                }
            };
            line.push('\n');
            let parent = path.parent().unwrap_or(Path::new("."));
            let result = std::fs::create_dir_all(parent).and_then(|()| {
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
                    .and_then(|mut file| file.write_all(line.as_bytes()))
            });
            if let Err(error) = result {
                tracing::error!(run_id = %run_id, %error, "failed to append journal entry");
            }
        })
    }

    fn rewrite<'a>(&'a self, run_id: &'a str, entries: Vec<JournalEntry>) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let Some(path) = self.run_file(run_id) else {
                return;
            };
            let mut content = String::new();
            for entry in &entries {
                match serde_json::to_string(entry) {
                    Ok(line) => {
                        content.push_str(&line);
                        content.push('\n');
                    }
                    Err(error) => {
                        tracing::error!(run_id = %run_id, %error, "failed to serialize journal entry");
                        return;
                    }
                }
            }
            let tmp = path.with_extension("jsonl.tmp");
            let parent = path.parent().unwrap_or(Path::new("."));
            let result = std::fs::create_dir_all(parent)
                .and_then(|()| std::fs::write(&tmp, content))
                .and_then(|()| std::fs::rename(&tmp, &path));
            if let Err(error) = result {
                tracing::error!(run_id = %run_id, %error, "failed to rewrite journal file");
            }
        })
    }
}

#[cfg(test)]
#[path = "journal_tests.rs"]
mod tests;
