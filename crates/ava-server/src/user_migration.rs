//! 存量公共层数据一次性迁移到用户分区（幂等，用户级数据隔离阶段三）。
//!
//! 旧布局（v0）把用户私有数据直接落 `<data_dir>` 根；新布局按登录账号
//! 分区（`<data_dir>/users/<uid>/`）。迁移在首次登录（本地口令登录 /
//! 注册 / 企业会话签发 / 重启恢复登录态）验证成功后、进程级用户绑定
//! 前执行——此时目标分区尚未被写入，同盘 rename 原子搬运，中断现场
//! 重跑补齐（幂等）。
//!
//! - 条目：`projects/`、`providers.json`、`secrets.json`、`keys/`（密文
//!   主密钥）、`user.db`（含 -shm/-wal）、`jobs/`、`logs/`；v2 追加
//!   `sessions_meta.json`、`sessions_archive.json`。全部**原名搬入**：
//!   分区库与公共根库同名（db.rs `open_db` 统一开 `user.db`），无需改名。
//! - 标记：迁移完成写 `<partition>/.migrated-v1`，重跑快速返回 no-op。
//! - 冲突：目标已存在（中断现场 + 用户已写入的混合）→ 保留分区侧新
//!   数据、跳过公共层条目并记录，不覆盖。
//! - 容忍条目：`jobs/`、`logs/` 在 Windows 下可能被运行中句柄占用导致
//!   rename 失败 → 跳过不 fail loud（残留无害，重启后日志/任务落盘
//!   自然写分区）。
//! - 其余条目 rename 失败 fail loud（调用方 warn 记录，旧数据保留在
//!   公共层，下次登录重试）。
//!
//! **新注册账号例外**（UX 报告 P0-3）：迁移仅适用于隔离改造前已存在的账号；
//! 注册/企业首登的新账号经 [`mark_partition_fresh`] 写标记 + 预建 butler 空文件，
//! 永久跳过机器级遗留数据继承（新账号对公共层历史数据无权属）。

use std::io;
use std::path::Path;

/// 迁移报告：实际搬运 / 冲突跳过的条目名。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MigrationReport {
    /// 标记文件已存在（此前已完成迁移），本次 no-op。
    pub already_migrated: bool,
    /// 本次实际搬运到分区的条目名。
    pub moved: Vec<String>,
    /// 目标已存在而跳过（保留分区侧新数据）的条目名。
    pub skipped: Vec<String>,
}

/// 旧布局公共层条目（相对 `<data_dir>`）。
const LEGACY_ENTRIES: &[&str] = &[
    "projects",
    "providers.json",
    "secrets.json",
    "keys",
    "user.db",
    "user.db-shm",
    "user.db-wal",
    "jobs",
    "logs",
    // v2 追加：会话转正元信息与归档状态（此前落公共根，跨账号共享泄漏）。
    "sessions_meta.json",
    "sessions_archive.json",
    // v3 追加：管家台账/信箱/对话/注意力（此前落机器级公共目录，被各账号
    // 分区「缺失即复制」逻辑继承 → 新账号看到他人历史任务，UX 报告 P0-3）。
    "butler",
];

/// 运行中可能被句柄占用的目录（rename 失败容忍跳过，不 fail loud）。
const TOLERANT_ENTRIES: &[&str] = &["jobs", "logs", "butler"];

/// 迁移标记文件名（位于分区根）。v2：追加 sessions_meta/archive 搬迁，
/// 已完成 v1 的存量分区重跑补齐（各条目独立幂等）。
const MIGRATED_MARKER: &str = ".migrated-v2";

/// 写迁移完成标记（tmp 无需原子性：内容仅为时间戳，损坏重跑幂等补齐）。
fn write_migrated_marker(partition: &Path) -> io::Result<()> {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    std::fs::write(partition.join(MIGRATED_MARKER), format!("{{\"migrated_at_secs\":{secs}}}\n"))
}

/// 预建/补齐分区内 butler 存储文件（幂等，仅在缺失时写空文件）。
///
/// 四个存储（台账 roster、信箱 notices、对话 conversation、注意力 attention）
/// 各自带「分区文件缺失且存在机器级旧文件 → 一次性复制搬迁」的兼容逻辑；
/// 只要分区文件存在（哪怕内容为空），复制即被跳过。新账号与存量分区都必须
/// 四件齐全，否则缺失项仍会继承机器级历史（UX 报告 P0-3 残留）。
fn ensure_butler_files(partition: &Path) -> io::Result<()> {
    let butler_dir = partition.join("butler");
    std::fs::create_dir_all(&butler_dir)?;
    for (name, contents) in [
        ("conversation.jsonl", ""),
        // 台账/注意力：`{}` 经 `#[serde(default)]` 反序列化为缺省空档。
        ("roster.json", "{}"),
        ("attention.json", "{}"),
        ("notices.jsonl", ""),
    ] {
        let path = butler_dir.join(name);
        if !path.exists() {
            std::fs::write(&path, contents.as_bytes())?;
        }
    }
    Ok(())
}

/// 分区基线保障（幂等）：butler 四件套 + 缺省工作空间目录。
///
/// 缺省工作空间（`<partition>/workspaces/default_workspace`）是未指定工作空间的
/// 会话落点，也是前端文件树与终端的根；早期版本只算路径不落盘，指向该路径的
/// 历史会话会让文件树报 `not a directory`。分区初始化时补齐，存量账号下次登录
/// 即恢复。
fn ensure_partition_baseline(data_dir: &Path, user_id: &str, partition: &Path) -> io::Result<()> {
    ensure_butler_files(partition)?;
    let partition = ava_harness::transcript::UserPartition::for_user(data_dir, user_id)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    std::fs::create_dir_all(crate::sessions::default_workspace_for(&partition))
}

/// 把旧布局公共层条目搬运到 `users/<uid>/` 分区（幂等）。
pub fn run_user_data_migration(data_dir: &Path, user_id: &str) -> io::Result<MigrationReport> {
    ava_harness::transcript::user::validate_user_id(user_id)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    let partition = data_dir.join("users").join(user_id);
    let marker = partition.join(MIGRATED_MARKER);
    if marker.exists() {
        // 存量分区确定性补齐 butler 四件套（v3）：缺失项若继续靠「机器级复制」
        // 兜底，就会在下次读管家页时继承他人历史，这里落空文件切断继承。
        ensure_partition_baseline(data_dir, user_id, &partition)?;
        return Ok(MigrationReport {
            already_migrated: true,
            ..Default::default()
        });
    }
    std::fs::create_dir_all(&partition)?;
    let mut report = MigrationReport::default();
    for name in LEGACY_ENTRIES {
        let src = data_dir.join(name);
        if !src.exists() {
            continue;
        }
        let dst = partition.join(name);
        if dst.exists() {
            report.skipped.push((*name).to_string());
            continue;
        }
        match std::fs::rename(&src, &dst) {
            Ok(()) => report.moved.push((*name).to_string()),
            Err(e) if TOLERANT_ENTRIES.contains(name) => {
                tracing::warn!(entry = name, error = %e, "user_migration: 运行中条目被占用，跳过（重启后自然收敛）");
                report.skipped.push((*name).to_string());
            }
            Err(e) => return Err(e),
        }
    }
    ensure_partition_baseline(data_dir, user_id, &partition)?;
    write_migrated_marker(&partition)?;
    Ok(report)
}

/// 新注册账号的分区初始化（UX 报告 P0-3）：新账号对机器级遗留数据**无任何权属**，
/// 注册即声明「本分区不从公共层继承任何数据」：
/// - 写 `.migrated-v2` 标记：后续 login / 重启恢复触发的旧布局收敛迁移对本分区
///   快速 no-op，机器级 `user.db`（历史任务）/`projects/` 等不会搬入；
/// - 预建 butler 四件套（台账 roster、信箱 notices、对话 conversation、注意力
///   attention）空文件：butler 存储层「分区文件缺失则一次性搬迁机器级旧文件」
///   的逻辑因分区文件已存在而跳过，新账号管家从零开始（不再出现他人历史任务）。
///
/// 与 [`run_user_data_migration`] 的差别：后者是把公共层遗留数据**搬入**既有
/// 账号分区（升级路径），本函数是让全新账号**永久跳过**该继承（隔离路径）。
pub fn mark_partition_fresh(data_dir: &Path, user_id: &str) -> io::Result<()> {
    ava_harness::transcript::user::validate_user_id(user_id)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    let partition = data_dir.join("users").join(user_id);
    std::fs::create_dir_all(&partition)?;
    write_migrated_marker(&partition)?;
    ensure_partition_baseline(data_dir, user_id, &partition)
}

#[cfg(test)]
#[path = "user_migration_tests.rs"]
mod tests;
