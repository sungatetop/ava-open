//! `db` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! N11 回归：分区库仅经 open_db（init_db）打开即播种全部内置供应商行——
//! 覆盖注册/切号后 rebind 打开新分区库的场景（启动播种 bootstrap 之外的自愈路径）。
//! 键控池回归：显式分区 get_in 双分区隔离 + 迁移窗口句柄释放只关公共根池。

use serial_test::serial;
use std::path::PathBuf;

use ava_harness::transcript::UserPartition;

use super::{close_all_pools_for, init_db, prewarm};

/// 建独立临时目录，返回目录路径。
fn setup(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_db_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
#[serial]
fn open_db_seeds_builtin_provider_rows() {
    let dir = setup("seed");
    let pool = init_db(&dir).unwrap();
    let conn = pool.get_in(&UserPartition::public(&dir)).unwrap();
    let builtin: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM providers WHERE builtin = 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        builtin as usize,
        crate::providers::provider_catalog::BUILTIN_PROVIDER_SEEDS.len()
    );
    // custom 占位行存在（自定义模型归属，N11 场景）。
    let custom: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM providers WHERE name = 'custom'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(custom, 1);
}

/// 双分区隔离：get_in 显式分区懒开各自的库文件，写读互不串（用户级数据隔离）。
#[test]
#[serial]
fn keyed_pool_partitions_are_isolated() {
    let dir = setup("keyed");
    let pool = init_db(&dir).unwrap();
    let pa = UserPartition::partition_for(&dir, Some("uid-a")).unwrap();
    let pb = UserPartition::partition_for(&dir, Some("uid-b")).unwrap();

    // 分区 A：建表写入标记。
    pool.get_in(&pa)
        .unwrap()
        .execute_batch("CREATE TABLE marker(v TEXT); INSERT INTO marker VALUES ('from-a');")
        .unwrap();

    // 分区 A 读回自己的标记。
    let a_val: String = pool
        .get_in(&pa)
        .unwrap()
        .query_row("SELECT v FROM marker", [], |r| r.get(0))
        .unwrap();
    assert_eq!(a_val, "from-a");

    // 分区 B 是独立库：查不到 A 的表。
    let b_missing = pool
        .get_in(&pb)
        .unwrap()
        .query_row::<String, _, _>("SELECT v FROM marker", [], |r| r.get(0))
        .is_err();
    assert!(b_missing, "分区 B 不应看到分区 A 的表");

    // 分区 B 写入自己的标记，分区 A 不受影响。
    pool.get_in(&pb)
        .unwrap()
        .execute_batch("CREATE TABLE marker(v TEXT); INSERT INTO marker VALUES ('from-b');")
        .unwrap();
    let a_val_after: String = pool
        .get_in(&pa)
        .unwrap()
        .query_row("SELECT v FROM marker", [], |r| r.get(0))
        .unwrap();
    assert_eq!(a_val_after, "from-a");

    // 各分区库文件落点正确（`users/<uid>/user.db`）。
    assert!(pa.user_db().exists(), "分区 A 库文件应已落盘");
    assert!(pb.user_db().exists(), "分区 B 库文件应已落盘");
}

/// 迁移窗口句柄释放语义：close_all_pools_for 只换公共根（None 键）池为替身，
/// 显式分区键的池不受影响（连接与数据保持可用）。
#[test]
#[serial]
fn close_all_pools_keeps_partition_pools() {
    let dir = setup("closepools");
    let pool = init_db(&dir).unwrap();
    let pa = UserPartition::partition_for(&dir, Some("uid-a")).unwrap();
    pool.get_in(&pa)
        .unwrap()
        .execute_batch("CREATE TABLE marker(v TEXT); INSERT INTO marker VALUES ('keep');")
        .unwrap();

    // 模拟登录期迁移窗口的句柄释放（仅作用公共根池）。
    close_all_pools_for(&dir);

    // 显式分区池未被替换：连接仍可用且数据完好。
    let val: String = pool
        .get_in(&pa)
        .unwrap()
        .query_row("SELECT v FROM marker", [], |r| r.get(0))
        .unwrap();
    assert_eq!(val, "keep");
}

/// 跨数据根隔离：`prewarm` 只重开与分区同数据根的池。
///
/// 回归：分区键槽位按池索引，若跨数据根重开，别处数据根（测试各自临时目录）
/// 的池会把槽位指向本次分区的库文件，导致互不相关的用例并行时串库偶发失败。
#[test]
#[serial]
fn prewarm_is_scoped_to_same_data_dir() {
    let dir_a = setup("prewarm_a");
    let dir_b = setup("prewarm_b");
    let pool_b = init_db(&dir_b).unwrap();
    // B 数据根的公共根库写入标记。
    pool_b
        .get_in(&UserPartition::public(&dir_b))
        .unwrap()
        .execute_batch("CREATE TABLE marker(v TEXT); INSERT INTO marker VALUES ('from-b');")
        .unwrap();

    // 另一数据根 A 登录触发 prewarm。
    prewarm(&UserPartition::public(&dir_a));

    // B 的公共根池仍指向 B 的库文件：标记可读（未被重绑到 A 的库）。
    let val: String = pool_b
        .get_in(&UserPartition::public(&dir_b))
        .unwrap()
        .query_row("SELECT v FROM marker", [], |r| r.get(0))
        .unwrap();
    assert_eq!(val, "from-b", "跨数据根的池不应被 prewarm 重绑");
}
