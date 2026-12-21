//! 用户数据持久化：SQLite `user.db` + 迁移机制。
//!
//! 统一管理创作供应商、创作模型、任务类型默认配置与创作画布数据。
//! 落点用户分区感知：登录时 `users/<user_id>/user.db`，未登录回退
//! 公共根 `user.db`（同名，存量迁移原名搬入即生效，不存在文件名分裂）。
//!
//! 池生命周期与用户隔离（键控池）：服务在启动装配期构造连接池（可能早于
//! 登录），固化单一 `r2d2::Pool` 会让登录/切号后的连接停在旧路径（A/B 数据
//! 混入同一库）。[`LoginAwarePool`] 按「用户分区键」持有多个池：调用点
//! 经 [`LoginAwarePool::get_in`] 按显式分区取连接，或经
//! [`LoginAwarePool::get_seated`] 按座位槽当前绑定解析分区（未绑定回退公共根）；
//! 全模块不读进程级 `current_user`。登录/切号/登出时 [`prewarm`] 按调用方
//! 显式传入的分区强制重开该分区键的池（迁移幂等 + 替身池自愈）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock, Weak};

use ava_harness::transcript::UserPartition;
use r2d2_sqlite::SqliteConnectionManager;
use rusqlite::Connection;

/// SQLite 连接池类型：用户分区键控的动态池（显式分区经 `get_in` 取连接，
/// 登录/切号/登出后经 `prewarm` 重开指定分区键的池）。
pub type DbPool = Arc<LoginAwarePool>;

/// 分区键：与 [`UserPartition::uid`] 同构，`None` = 匿名公共根。
type PartitionKey = Option<Arc<str>>;

/// 共享连接池句柄。
type SharedPool = Arc<r2d2::Pool<SqliteConnectionManager>>;

/// 存活池注册表（Weak，不阻止释放）：登录/切号/登出时统一 prewarm。
static REGISTRY: RwLock<Vec<Weak<LoginAwarePool>>> = RwLock::new(Vec::new());

/// 登录感知的 SQLite 连接池包装（键控池容器）。
///
/// 持有 `data_dir` 与「分区键 → 池」映射：显式分区经 [`Self::get_in`] 懒开
/// 取连接，身份切换时由 [`prewarm`] 强制重开指定分区键的池。
pub struct LoginAwarePool {
    data_dir: PathBuf,
    pools: RwLock<HashMap<PartitionKey, SharedPool>>,
}

impl LoginAwarePool {
    /// 打开（或创建）所有分区共享的池容器（池按分区懒开，构造期不预开）。
    pub fn new(data_dir: &Path) -> Result<Arc<Self>, String> {
        let this = Arc::new(Self {
            data_dir: data_dir.to_path_buf(),
            pools: RwLock::new(HashMap::new()),
        });
        {
            let mut reg = REGISTRY
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            reg.retain(|w| w.strong_count() > 0);
            reg.push(Arc::downgrade(&this));
        }
        Ok(this)
    }

    /// 分区 → 缓存键（与 [`UserPartition::uid`] 同构）。
    fn cache_key(partition: &UserPartition) -> PartitionKey {
        partition.uid().map(Arc::from)
    }

    /// 取指定分区键的池（懒开：未命中则建池并缓存，double-check 防并发重复建）。
    fn pool_for(&self, partition: &UserPartition) -> Result<SharedPool, String> {
        let key = Self::cache_key(partition);
        {
            let pools = self
                .pools
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(pool) = pools.get(&key) {
                return Ok(pool.clone());
            }
        }
        let mut pools = self
            .pools
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(pool) = pools.get(&key) {
            // double-check：等待写锁期间已被并发懒开。
            return Ok(pool.clone());
        }
        let pool = Arc::new(open_db(partition)?);
        pools.insert(key, pool.clone());
        Ok(pool)
    }

    /// 按显式用户分区取一个连接（目标分区库懒开）。
    pub fn get_in(
        &self,
        partition: &UserPartition,
    ) -> Result<r2d2::PooledConnection<SqliteConnectionManager>, String> {
        self.pool_for(partition)?
            .get()
            .map_err(|e| format!("获取数据库连接失败: {e}"))
    }

    /// 按座位当前绑定取一个连接：座位已绑定用户 → 该用户分区库；未绑定 →
    /// 公共根库（登录前装配期语义）。分区每次调用实时解析，登录/切号即时生效。
    pub fn get_seated(
        &self,
        seat: &crate::seat::SeatSlot,
    ) -> Result<r2d2::PooledConnection<SqliteConnectionManager>, String> {
        let partition = seat.partition_or_public(&self.data_dir);
        self.get_in(&partition)
    }

    /// 强制重开指定分区的池（登录/切号/登出时调用；迁移幂等）。
    ///
    /// - 迁移窗口替换进来的内存替身池经此重绑回目标分区真实路径（自愈）；
    /// - 登出（公共分区）时重开公共根真实库；
    /// - 其余分区键的池保留（切号后旧分区并发请求安全）；
    /// - 重开失败保留旧池并告警（由 [`prewarm`] 记录，降级语义与既有一致）。
    fn reopen(&self, partition: &UserPartition) -> Result<(), String> {
        let pool = Arc::new(open_db(partition)?);
        self.pools
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(Self::cache_key(partition), pool);
        Ok(())
    }
}

/// 登录/切号/登出后重开同数据根存活池中指定分区的池（分区由调用方显式传入，
/// 不再按进程级 `current_user` 解析）。
///
/// **同数据根过滤**：只重开 `data_dir` 与 `partition` 一致的池。分区键槽位是
/// 按池（不是按数据根）索引的，若跨数据根重开，会把别处数据根池的槽位指向
/// 本次分区的库文件（生产只有单一数据根，行为不变；测试各自临时目录时会
/// 串库，表现为互不相关的用例偶发断言失败）。
pub fn prewarm(partition: &UserPartition) {
    let pools: Vec<Arc<LoginAwarePool>> = REGISTRY
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter_map(Weak::upgrade)
        .filter(|pool| pool.data_dir.as_path() == partition.data_dir())
        .collect();
    for pool in pools {
        if let Err(e) = pool.reopen(partition) {
            tracing::warn!(error = %e, "重开数据库连接池失败");
        }
    }
}

/// 打开（或创建）工作空间数据库连接池，并执行迁移建表（兼容旧调用点）。
pub fn init_db(data_dir: &Path) -> Result<DbPool, String> {
    LoginAwarePool::new(data_dir)
}

/// 迁移窗口替身池：单连接内存库，预跑迁移建表，保证窗口内 `get()` 仍可用
/// （查询返回空集而非报表不存在）。
///
/// 内存库各连接互不共享，必须 `max_size(1)`；否则第二个连接拿到的是另一张
/// 空库（迁移记录互不可见）。
fn scratch_pool() -> Result<r2d2::Pool<SqliteConnectionManager>, String> {
    let manager =
        SqliteConnectionManager::memory().with_init(|c| c.execute_batch("PRAGMA foreign_keys=ON;"));
    let pool = r2d2::Pool::builder()
        .max_size(1)
        .build(manager)
        .map_err(|e| format!("创建内存替身池失败: {e}"))?;
    run_migrations(&pool)?;
    Ok(pool)
}

/// 释放 `data_dir` 同源池的公共根（None 键）数据库文件句柄（换成内存替身）。
///
/// 用于登录期旧布局迁移窗口：Windows 下 rename 打开中的 SQLite 文件必失败
/// （os error 32），迁移须先释放本进程对公共根 `user.db` 的连接句柄。
/// 仅替换公共根池即可——迁移把公共根 `user.db` rename 进 `users/<uid>/`，
/// 目标分区库 rename 前不存在、无句柄可占（旧版关所有池过度）。换入的
/// 替身池留在 [`REGISTRY`]，随后的 [`prewarm`] 将目标分区键的池重绑回
/// 真实路径自愈；被换出的真实池若仍有检出的连接，随连接归还一并关闭。
pub fn close_all_pools_for(data_dir: &Path) {
    let pools: Vec<Arc<LoginAwarePool>> = REGISTRY
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter_map(Weak::upgrade)
        .filter(|pool| pool.data_dir.as_path() == data_dir)
        .collect();
    for pool in pools {
        match scratch_pool() {
            Ok(scratch) => {
                pool.pools
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(None, Arc::new(scratch));
            }
            Err(e) => {
                tracing::warn!(error = %e, "释放数据库池句柄失败（迁移窗口降级，下次登录重试）");
            }
        }
    }
}

/// 打开（或创建）数据库连接池：显式分区路径 + 建目录 + PRAGMA + 迁移。
fn open_db(partition: &UserPartition) -> Result<r2d2::Pool<SqliteConnectionManager>, String> {
    // 两侧同名（`user.db`）：存量迁移原名搬入即生效，无需改名。
    let db_path = partition.user_db();
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建数据目录失败: {e}"))?;
    }
    let manager = SqliteConnectionManager::file(&db_path)
        .with_init(|c| c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;"));
    let pool = r2d2::Pool::new(manager).map_err(|e| format!("创建连接池失败: {e}"))?;
    run_migrations(&pool)?;
    Ok(pool)
}

/// 单条迁移步骤：纯 SQL 脚本或 Rust fn（连接级，如种子播种）。
enum MigrationStep {
    Sql(&'static str),
    Fn(fn(&Connection) -> Result<(), String>),
}

/// 应用迁移（幂等，基于 schema_migrations 版本号）。
fn run_migrations(pool: &r2d2::Pool<SqliteConnectionManager>) -> Result<(), String> {
    let conn = pool.get().map_err(|e| format!("获取连接失败: {e}"))?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
        );",
    )
    .map_err(|e| format!("创建迁移表失败: {e}"))?;

    let applied = applied_versions(&conn)?;

    // 版本号递增的迁移列表（新增迁移追加到末尾）。
    let migrations: Vec<(u32, MigrationStep)> = vec![
        (
            1,
            MigrationStep::Sql(include_str!("migrations/v1_creative.sql")),
        ),
        (
            2,
            MigrationStep::Sql(include_str!("migrations/v2_providers.sql")),
        ),
        (
            3,
            MigrationStep::Sql(include_str!("migrations/v3_workspaces.sql")),
        ),
        (
            4,
            MigrationStep::Sql(include_str!("migrations/v4_agents.sql")),
        ),
        (
            5,
            MigrationStep::Sql(include_str!("migrations/v5_tasks.sql")),
        ),
        (
            6,
            MigrationStep::Sql(include_str!("migrations/v6_plugins.sql")),
        ),
        (
            7,
            MigrationStep::Sql(include_str!("migrations/v7_settings.sql")),
        ),
        (
            8,
            MigrationStep::Sql(include_str!("migrations/v8_creative_models_ext.sql")),
        ),
        (
            9,
            MigrationStep::Sql(include_str!("migrations/v9_creative_providers_unify.sql")),
        ),
        (
            10,
            MigrationStep::Sql(include_str!("migrations/v10_drop_creative_models.sql")),
        ),
        (
            11,
            MigrationStep::Sql(include_str!("migrations/v11_drop_legacy_aliyun_kimi.sql")),
        ),
        (
            12,
            MigrationStep::Sql(include_str!("migrations/v12_task_session_mode.sql")),
        ),
        (
            13,
            MigrationStep::Sql(include_str!("migrations/v13_model_records.sql")),
        ),
        (
            14,
            MigrationStep::Sql(include_str!("migrations/v14_providers_canonical.sql")),
        ),
        (
            15,
            MigrationStep::Sql(include_str!("migrations/v15_task_source.sql")),
        ),
        (
            16,
            MigrationStep::Sql(include_str!("migrations/v16_quick_commands.sql")),
        ),
        (
            17,
            MigrationStep::Sql(include_str!("migrations/v17_model_test_state.sql")),
        ),
        // v18：内置供应商行种子播种（连接级 fn）。修复「种子仅播种启动时分区，
        // 注册/切号新建的分区库缺 builtin 行 → custom 模型导入 400」——任意分区
        // 库打开点（启动 / 注册 / 切号 prewarm）跑迁移即补齐，存量库自愈。
        (
            18,
            MigrationStep::Fn(crate::providers::provider_catalog::seed_builtin_rows_conn),
        ),
        // v19：内置智能体补种（连接级 fn，幂等 INSERT OR IGNORE）。修复「内置
        // 智能体只在启动期播种公共根库，注册/切号新建的分区库为空 → 新账号
        // 智能体广场「暂无智能体」」（UX 报告 N-1）。
        (
            19,
            MigrationStep::Fn(crate::agents::seed_builtin_agents_conn),
        ),
    ];

    for (version, step) in migrations {
        if applied.contains(&version) {
            continue;
        }
        match step {
            MigrationStep::Sql(sql) => conn
                .execute_batch(sql)
                .map_err(|e| format!("迁移 v{version} 失败: {e}"))?,
            MigrationStep::Fn(f) => f(&conn).map_err(|e| format!("迁移 v{version} 失败: {e}"))?,
        }
        conn.execute(
            "INSERT OR IGNORE INTO schema_migrations (version) VALUES (?1)",
            [version],
        )
        .map_err(|e| format!("记录迁移 v{version} 失败: {e}"))?;
    }
    Ok(())
}

fn applied_versions(conn: &Connection) -> Result<std::collections::HashSet<u32>, String> {
    let mut stmt = conn
        .prepare("SELECT version FROM schema_migrations")
        .map_err(|e| format!("读取迁移版本失败: {e}"))?;
    let rows = stmt
        .query_map([], |row| row.get::<_, u32>(0))
        .map_err(|e| format!("读取迁移版本失败: {e}"))?;
    let mut set = std::collections::HashSet::new();
    for row in rows {
        set.insert(row.map_err(|e| format!("读取迁移版本失败: {e}"))?);
    }
    Ok(set)
}

#[cfg(test)]
#[path = "db_tests.rs"]
mod tests;
