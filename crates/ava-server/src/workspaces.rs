//! 多工作空间服务：注册/列出/移除工作空间。
//!
//! 工作空间元信息（id、path、name、created_at）持久化到 SQLite `user.db` 的
//! `workspaces` 表（见迁移 v3）。`workspace_id` 复用 `ava_harness::transcript::project_dir_for`
//! 由规范化路径确定性派生，保证同一路径映射到同一 id。

use std::path::Path;

use ava_harness::transcript::UserPartition;
use rusqlite::params;
use serde::Serialize;

use crate::db::{init_db, DbPool};

/// 工作空间信息（对外 DTO）。
#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceInfo {
    pub id: String,
    pub path: String,
    pub name: String,
    pub created_at: String,
    /// 该工作空间下的会话数。
    pub session_count: usize,
}

/// 工作空间 id → 真实路径映射（只读快照，供会话索引重建反查 `workspace_path`）。
///
/// 编码目录名不可逆（路径分隔符与路径内 `-` 折叠为同一字符），而注册表以
/// `id = project_dir_for(path)` 确定性派生，构成唯一的精确反向映射。库缺失 /
/// 打开失败 / 表不存在均返回空表——调用方据此降级为目录名（重建的既有行为）。
pub fn workspace_path_map(partition: &UserPartition) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    let db_path = partition.user_db();
    if !db_path.exists() {
        return map;
    }
    let Ok(conn) = rusqlite::Connection::open(&db_path) else {
        tracing::warn!(path = %db_path.display(), "workspaces 注册表打开失败，重建降级为目录名");
        return map;
    };
    let _ = conn.busy_timeout(std::time::Duration::from_millis(500));
    let Ok(mut stmt) = conn.prepare("SELECT id, path FROM workspaces") else {
        return map;
    };
    if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
        for (id, path) in rows.filter_map(std::result::Result::ok) {
            map.insert(id, path);
        }
    }
    map
}

/// 工作空间服务：基于 SQLite `user.db` 持久化。
pub struct WorkspaceService {
    pool: DbPool,
}

impl WorkspaceService {
    /// 新建工作空间服务（初始化 `user.db` 连接池）。
    pub fn new(data_dir: &Path) -> Self {
        let pool = init_db(data_dir).unwrap_or_else(|e| panic!("初始化 user.db 失败: {e}"));
        Self { pool }
    }

    /// 启动期幂等补建已注册工作空间的缺失目录（P0-3 历史兜底）。
    ///
    /// 早期版本注册工作空间不落盘建目录，历史注册记录指向的目录可能不存在，
    /// 会话 shell 以其为 cwd 全部报 `os error 3`。逐条 `create_dir_all`（已存在
    /// 为空操作）；单条失败仅告警不阻断启动（目录可能位于已拔出的盘符）。
    pub fn ensure_dirs(&self, partition: &UserPartition) {
        for info in self.list(partition) {
            let path = Path::new(&info.path);
            if path.is_dir() {
                continue;
            }
            if let Err(e) = std::fs::create_dir_all(path) {
                tracing::warn!(path = %info.path, error = %e, "工作空间目录补建失败");
            }
        }
    }

    /// 重命名工作空间显示名：仅更新注册表 `name` 字段，不动目录与 `workspace_id`。
    ///
    /// 名称校验：trim 后非空、上限 60 字符（按 Unicode 字符数计）。id 不存在时
    /// 返回 `Err`（HTTP 层映射 404）。
    pub fn rename(
        &self,
        partition: &UserPartition,
        id: &str,
        name: &str,
    ) -> Result<WorkspaceInfo, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("工作空间名称不能为空".to_string());
        }
        if name.chars().count() > 60 {
            return Err("工作空间名称过长（上限 60 字符）".to_string());
        }
        let conn = self.pool.get_in(partition)?;
        let updated = conn
            .execute(
                "UPDATE workspaces SET name = ?1 WHERE id = ?2",
                params![name, id],
            )
            .map_err(|e| format!("重命名工作空间失败: {e}"))?;
        if updated == 0 {
            return Err(format!("未知工作空间: {id}"));
        }
        self.get_by_id(partition, id)?
            .ok_or_else(|| format!("未知工作空间: {id}"))
    }

    /// 注册一个工作空间：校验路径存在并规范化，计算 `workspace_id` 后入库。
    ///
    /// 返回 `Ok(Some(info))` 表示新注册；`Ok(None)` 表示该路径已注册（返回既有记录）。
    pub fn register(
        &self,
        partition: &UserPartition,
        path: &str,
    ) -> Result<Option<WorkspaceInfo>, String> {
        // P0-3：注册工作空间时幂等落盘建目录（canonicalize 要求路径存在，
        // 新用户指向未创建的目录时注册会直接失败）。
        let path = Path::new(path);
        std::fs::create_dir_all(path)
            .map_err(|e| format!("无法创建目录 {}: {e}", path.display()))?;
        let canonical = path.canonicalize().map_err(|e| format!("路径无效: {e}"))?;
        // 剥离 Windows verbatim 前缀（`\\?\C:\dir` → `C:\dir`）：该字符串会经
        // 工作空间列表回流 UI（缺陷⑥），verbatim 形态与用户输入不一致。
        let canonical_str =
            ava_harness::transcript::strip_verbatim_prefix(&canonical.to_string_lossy());
        let id = ava_harness::transcript::project_dir_for(&canonical);
        let name = canonical
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("workspace")
            .to_string();

        let conn = self.pool.get_in(partition)?;
        // 已存在则直接返回既有记录。
        if let Ok(Some(info)) = self.get_by_id(partition, &id) {
            return Ok(Some(info));
        }
        conn.execute(
            "INSERT INTO workspaces (id, path, name) VALUES (?1, ?2, ?3)
             ON CONFLICT(path) DO NOTHING",
            params![id, canonical_str, name],
        )
        .map_err(|e| format!("注册工作空间失败: {e}"))?;
        Ok(self.get_by_id(partition, &id).unwrap_or(None))
    }

    /// 列出所有已注册工作空间（含会话数，按创建时间倒序）。
    pub fn list(&self, partition: &UserPartition) -> Vec<WorkspaceInfo> {
        let conn = match self.pool.get_in(partition) {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        let mut stmt = match conn
            .prepare("SELECT id, path, name, created_at FROM workspaces ORDER BY created_at DESC")
        {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map([], |r| {
            Ok(WorkspaceInfo {
                id: r.get(0)?,
                path: r.get(1)?,
                name: r.get(2)?,
                created_at: r.get(3)?,
                session_count: 0,
            })
        });
        let mut infos: Vec<WorkspaceInfo> = match rows {
            Ok(rows) => rows.filter_map(std::result::Result::ok).collect(),
            Err(_) => Vec::new(),
        };
        // 会话数：扫描 <分区>/projects/<workspace_id>/ 下 jsonl 数量（与会话
        // transcript 落点同分区，显式 partition 保证计数与分区一致）。
        for info in &mut infos {
            let store_dir = partition.projects().join(&info.id);
            info.session_count = std::fs::read_dir(&store_dir)
                .map(|entries| {
                    entries
                        .filter_map(std::result::Result::ok)
                        .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("jsonl"))
                        .count()
                })
                .unwrap_or(0);
        }
        infos
    }

    /// 移除一个工作空间。
    pub fn remove(&self, partition: &UserPartition, id: &str) -> Result<bool, String> {
        let conn = self.pool.get_in(partition)?;
        let n = conn
            .execute("DELETE FROM workspaces WHERE id = ?1", [id])
            .map_err(|e| format!("移除工作空间失败: {e}"))?;
        Ok(n > 0)
    }

    /// 迁移 workspaces 表 id：`旧 id → 新 id` 逐一改写（新 id 已存在则跳过该行）。
    ///
    /// 供启动期把旧哈希 id（`project_dir_for` 旧算法）改为 dsh 式可读键。
    pub fn migrate_workspace_ids(
        &self,
        partition: &UserPartition,
        mappings: &[(String, String)],
    ) -> Result<usize, String> {
        let conn = self.pool.get_in(partition)?;
        let mut updated = 0usize;
        for (old, new) in mappings {
            let exists: bool = conn
                .query_row(
                    "SELECT COUNT(*) FROM workspaces WHERE id = ?1",
                    params![new],
                    |r| r.get::<_, i64>(0),
                )
                .map(|n| n > 0)
                .map_err(|e| format!("查询工作空间冲突失败: {e}"))?;
            if exists {
                continue;
            }
            updated += conn
                .execute(
                    "UPDATE workspaces SET id = ?1 WHERE id = ?2",
                    params![new, old],
                )
                .map_err(|e| format!("迁移 workspace id 失败: {e}"))?;
        }
        Ok(updated)
    }

    fn get_by_id(
        &self,
        partition: &UserPartition,
        id: &str,
    ) -> Result<Option<WorkspaceInfo>, String> {
        let conn = self.pool.get_in(partition)?;
        let mut stmt = conn
            .prepare("SELECT id, path, name, created_at FROM workspaces WHERE id = ?1")
            .map_err(|e| e.to_string())?;
        let mut rows = stmt
            .query_map([id], |r| {
                Ok(WorkspaceInfo {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    name: r.get(2)?,
                    created_at: r.get(3)?,
                    session_count: 0,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.next().transpose().map_err(|e| e.to_string())
    }
}

#[cfg(test)]
#[path = "workspaces_tests.rs"]
mod tests;
