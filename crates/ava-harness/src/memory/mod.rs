//! `memory` — 跨会话持久记忆规范模块（收敛自 ava-memory）。
//!
//! 自动记忆（memdir / auto-memory）机制：纯文件存储、
//! 无数据库、无向量库。记忆就是 Markdown + 目录：
//!
//! ```text
//! <AVA_HOME 或 ~/.ava-ai>/projects/<project-dir>/memory/
//! ├── MEMORY.md                    # 索引（每次会话加载，有界）
//! ├── user_role.md                 # 用户记忆
//! ├── feedback_testing.md          # 反馈记忆
//! ├── project_release_freeze.md    # 项目记忆
//! ├── reference_linear_ingest.md   # 参考记忆
//! └── .extract-state.json          # 提取游标 + 整合节流状态
//! ```
//!
//! 核心概念：
//! - **四型封闭分类**：`user / feedback / project / reference`。
//! - **只存"项目状态不可推导"的信息**：代码、架构、git 历史不存记忆。
//! - **索引有界**：`MEMORY.md` 有 200 行 / 25KB 双上限，避免污染上下文。
//! - **保存两步**：① 写主题文件；② 在 `MEMORY.md` 加一行指针。
//! - **召回**：扫描 frontmatter → 轻量子查询选 ≤5 条，冷启动回退关键词打分。
//!
//! ## 职责边界（规范层，非运行层）
//!
//! 本模块只定义记忆的**规范**：格式（frontmatter/索引）、类型（四型）、
//! 读写（`MemoryStore`）、存储（目录布局/游标状态）、召回（`recall`）、
//! 确定性检索（`search`，`memory_search` 工具）、工具（`SaveMemory` /
//! `RecallMemory` / `ListMemories` / `ReadMemory` / `DeleteMemory`）与提示词
//! （提取/整合/主会话行为）。
//!
//! **不包含** fork-agent 运行时：会话结束后的记忆沉淀由编排层后台 spawn
//! forkAgent（fork 主会话历史 + 注入记忆总结消息 + 记忆工具，走独立
//! QueryEngine）完成，见 `docs/design/ava-memory-two-phase-design.md`。

pub mod frontmatter;
pub mod index;
pub mod paths;
pub mod prompt;
pub mod provider;
pub mod recall;
pub mod scan;
pub mod search;
pub mod state;
pub mod store;
pub mod tool;
pub mod types;

pub use frontmatter::{parse_frontmatter, render_frontmatter, strip_html_comments, MemoryFrontmatter};
pub use index::{
    format_index_line, read_entrypoint, remove_index_line, truncate_entrypoint, upsert_index_line,
    ENTRYPOINT_NAME, MAX_ENTRYPOINT_BYTES, MAX_ENTRYPOINT_LINES, MAX_INDEX_LINE_CHARS,
};
pub use paths::{validate_memory_path, MemoryPaths};
pub use prompt::build_memory_prompt;
pub use provider::{MemoryHit, StoreMemoryProvider};
pub use recall::{find_relevant_memories, keyword_relevant_memories};
pub use scan::{
    diff_files, format_memory_manifest, scan_memory_files, snapshot_files, MAX_SCAN_RESULTS,
    SCAN_HEAD_LINES,
};
pub use search::{search_memories, SearchHit, DEFAULT_SEARCH_LIMIT, MAX_SEARCH_LIMIT};
pub use state::{
    consolidate_due, consolidate_threshold, load_state, save_state, ExtractState, SessionCursor,
    CONSOLIDATE_MIN_INTERVAL_MS, CONSOLIDATE_THRESHOLD_ENV, DEFAULT_CONSOLIDATE_EVERY_SESSIONS,
    EXTRACT_STATE_FILE,
};
pub use store::{MemoryFile, MemoryStore};
pub use tool::{DeleteMemory, ListMemories, ReadMemory, RecallMemory, SaveMemory, SearchMemories};
pub use types::{parse_memory_type, MemoryHeader, MemoryType};

/// 错误类型。
#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid memory path: {0}")]
    InvalidPath(String),
    #[error("provider: {0}")]
    Provider(String),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("transcript: {0}")]
    Transcript(String),
    #[error("no provider available for memory recall")]
    NoProvider,
}

/// crate 级 `Result` 别名。
pub type Result<T> = std::result::Result<T, MemoryError>;
