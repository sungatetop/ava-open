//! `user_migration` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 覆盖：旧布局搬运 roundtrip、标记幂等（重跑 no-op）、冲突保留分区侧、
//! 无旧数据仍写标记、非法 uid 拒绝。

use std::fs;
use std::path::{Path, PathBuf};

use serial_test::serial;

use super::{mark_partition_fresh, run_user_data_migration};

fn temp_dir(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ava_user_migration_{}_{name}", std::process::id()))
}

/// 构造旧布局公共层条目：返回 `<data_dir>`。
fn seed_legacy(root: &Path) {
    let projects = root.join("projects").join("proj-a");
    fs::create_dir_all(projects.join("subagents")).unwrap();
    fs::write(projects.join("s1.jsonl"), "{\"msg\":1}\n").unwrap();
    fs::write(projects.join("subagents").join("side.jsonl"), "{}\n").unwrap();
    fs::write(root.join("providers.json"), "{\"providers\":[]}\n").unwrap();
    fs::write(root.join("secrets.json"), "{\"version\":2,\"data\":{}}\n").unwrap();
    fs::create_dir_all(root.join("keys")).unwrap();
    fs::write(root.join("keys").join("master.key"), "master-key-bytes\n").unwrap();
    fs::write(root.join("user.db"), "sqlite-bytes\n").unwrap();
    fs::create_dir_all(root.join("jobs").join("sess-1")).unwrap();
    fs::write(
        root.join("jobs").join("sess-1").join("job-1.log"),
        "job log\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("logs")).unwrap();
    fs::write(root.join("logs").join("ava-server.log"), "server log\n").unwrap();
}

#[test]
#[serial]
fn moves_legacy_entries_into_partition() {
    let dir = temp_dir("moves");
    let _ = fs::remove_dir_all(&dir);
    seed_legacy(&dir);

    let report = run_user_data_migration(&dir, "11111111-1111-4111-8111-111111111111").unwrap();
    assert!(report.skipped.is_empty());
    let moved: Vec<&str> = report.moved.iter().map(String::as_str).collect();
    assert_eq!(
        moved,
        vec![
            "projects",
            "providers.json",
            "secrets.json",
            "keys",
            "user.db",
            "jobs",
            "logs"
        ]
    );

    let partition = dir
        .join("users")
        .join("11111111-1111-4111-8111-111111111111");
    assert_eq!(
        fs::read_to_string(partition.join("projects").join("proj-a").join("s1.jsonl")).unwrap(),
        "{\"msg\":1}\n"
    );
    assert_eq!(
        fs::read_to_string(partition.join("keys").join("master.key")).unwrap(),
        "master-key-bytes\n"
    );
    // user.db 原名搬入分区（分区库与公共根库同名，无重命名）。
    assert_eq!(
        fs::read_to_string(partition.join("user.db")).unwrap(),
        "sqlite-bytes\n"
    );
    assert!(partition.join(".migrated-v2").exists());
    // 旧路径不再存在。
    for name in [
        "projects",
        "providers.json",
        "secrets.json",
        "keys",
        "user.db",
        "jobs",
        "logs",
    ] {
        assert!(!dir.join(name).exists(), "{name} 应已搬入分区");
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn marker_makes_rerun_noop() {
    let dir = temp_dir("rerun");
    let _ = fs::remove_dir_all(&dir);
    seed_legacy(&dir);
    let uid = "22222222-2222-4222-8222-222222222222";

    run_user_data_migration(&dir, uid).unwrap();
    // 重跑前公共层又出现一个同名条目（模拟其他写入）：标记存在 → 不搬。
    fs::create_dir_all(dir.join("projects").join("late")).unwrap();

    let report = run_user_data_migration(&dir, uid).unwrap();
    assert!(report.already_migrated);
    assert!(report.moved.is_empty() && report.skipped.is_empty());
    assert!(
        dir.join("projects").join("late").exists(),
        "标记后公共层条目不再搬运"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn skips_conflicting_targets_keeps_partition_side() {
    let dir = temp_dir("conflict");
    let _ = fs::remove_dir_all(&dir);
    seed_legacy(&dir);
    let uid = "33333333-3333-4333-8333-333333333333";
    // 中断现场：分区已有新写的 secrets.json。
    let partition = dir.join("users").join(uid);
    fs::create_dir_all(&partition).unwrap();
    fs::write(
        partition.join("secrets.json"),
        "{\"version\":2,\"data\":{\"k\":\"v2:NEW\"}}\n",
    )
    .unwrap();

    let report = run_user_data_migration(&dir, uid).unwrap();
    assert_eq!(report.skipped, vec!["secrets.json".to_string()]);
    assert!(!report.moved.iter().any(|m| m == "secrets.json"));
    // 分区侧新数据未被覆盖，公共层旧文件保留待人工处理。
    assert_eq!(
        fs::read_to_string(partition.join("secrets.json")).unwrap(),
        "{\"version\":2,\"data\":{\"k\":\"v2:NEW\"}}\n"
    );
    assert!(dir.join("secrets.json").exists());
    // 其余条目照常搬运。
    assert!(report.moved.contains(&"projects".to_string()));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn no_legacy_entries_writes_marker() {
    let dir = temp_dir("noop");
    let _ = fs::remove_dir_all(&dir);
    let uid = "44444444-4444-4444-8444-444444444444";

    let report = run_user_data_migration(&dir, uid).unwrap();
    assert!(report.moved.is_empty() && report.skipped.is_empty());
    assert!(dir.join("users").join(uid).join(".migrated-v2").exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn rejects_invalid_user_id() {
    let dir = temp_dir("baduid");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let err = run_user_data_migration(&dir, "../evil").unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    assert!(!dir.join("evil").exists());

    let _ = fs::remove_dir_all(&dir);
}

/// 新注册账号分区初始化（UX 报告 P0-3）：写标记 + 预建 butler 空文件，
/// 机器级遗留数据（user.db / butler 对话）不得搬入。
#[test]
#[serial]
fn mark_partition_fresh_blocks_legacy_inheritance() {
    let dir = temp_dir("fresh");
    let _ = fs::remove_dir_all(&dir);
    seed_legacy(&dir);
    // 机器级 butler 遗留对话（新账号管家页历史泄漏源）。
    fs::create_dir_all(dir.join("butler")).unwrap();
    fs::write(
        dir.join("butler").join("conversation.jsonl"),
        "{\"id\":\"old\",\"role\":\"butler\",\"content\":\"审批待办积压\",\"ts\":\"t\"}\n",
    )
    .unwrap();
    let uid = "55555555-5555-4555-8555-555555555555";

    mark_partition_fresh(&dir, uid).unwrap();

    let partition = dir.join("users").join(uid);
    // 迁移标记落盘：后续 login / 重启恢复的收敛迁移对本分区 no-op。
    assert!(partition.join(".migrated-v2").exists());
    // butler 分区文件已预建为空态（读取为空对话 / 缺省注意力档）。
    assert_eq!(fs::read_to_string(partition.join("butler").join("conversation.jsonl")).unwrap(), "");
    assert_eq!(fs::read_to_string(partition.join("butler").join("attention.json")).unwrap(), "{}");

    // 有标记后，收敛迁移不再搬运任何机器级遗留条目。
    let report = run_user_data_migration(&dir, uid).unwrap();
    assert!(report.already_migrated);
    assert!(report.moved.is_empty());
    assert!(dir.join("user.db").exists(), "机器级 user.db 不得搬入新账号分区");
    assert!(
        dir.join("butler").join("conversation.jsonl").exists(),
        "机器级 butler 对话保留在公共层，不进新分区"
    );
    assert!(!partition.join("user.db").exists());

    let _ = fs::remove_dir_all(&dir);
}

/// mark_partition_fresh 同样拒绝非法 uid（与 run_user_data_migration 同一校验）。
#[test]
#[serial]
fn mark_partition_fresh_rejects_invalid_user_id() {
    let dir = temp_dir("freshbad");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let err = mark_partition_fresh(&dir, "../evil").unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    assert!(!dir.join("evil").exists());

    let _ = fs::remove_dir_all(&dir);
}
