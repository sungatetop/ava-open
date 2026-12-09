//! `bootstrap` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 演练内置供应商种子行的幂等 upsert（v14 后 bootstrap 仅剩种子职责）。

use ava_harness::transcript::UserPartition;
use serial_test::serial;
use std::path::PathBuf;

use super::bootstrap;
use crate::db::init_db;

/// 建独立临时目录，返回目录路径。
fn setup(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_bootstrap_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
#[serial]
fn seeds_builtin_rows_and_preserves_user_base_url() {
    let dir = setup("seed");
    // 预置一行用户自定义连接（builtin=0，已编辑 base_url）。
    let pool = init_db(&dir).unwrap();
    {
        let conn = pool.get_in(&UserPartition::public(&dir)).unwrap();
        conn.execute(
            "INSERT INTO providers (name, base_url) VALUES ('local', 'http://127.0.0.1/v1')",
            [],
        )
        .unwrap();
    }
    drop(pool);

    bootstrap(&dir, 8765);

    let pool = init_db(&dir).unwrap();
    let conn = pool.get_in(&UserPartition::public(&dir)).unwrap();
    // 内置行 builtin=1 且 custom 占位存在。
    let builtin_dashscope: i64 = conn
        .query_row(
            "SELECT builtin FROM providers WHERE name='dashscope'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(builtin_dashscope, 1);
    let custom_row: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM providers WHERE name='custom' AND builtin=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(custom_row, 1);
    // 种子不覆盖用户已编辑的 base_url，且自定义行保持 builtin=0。
    let local_base: String = conn
        .query_row(
            "SELECT base_url FROM providers WHERE name='local'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(local_base, "http://127.0.0.1/v1");
    let builtin_local: i64 = conn
        .query_row(
            "SELECT builtin FROM providers WHERE name='local'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(builtin_local, 0);
}

#[test]
#[serial]
fn seed_is_idempotent_on_restart() {
    let dir = setup("idempotent");
    bootstrap(&dir, 8765);
    bootstrap(&dir, 8765); // 第二次启动

    let pool = init_db(&dir).unwrap();
    let conn = pool.get_in(&UserPartition::public(&dir)).unwrap();
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM providers WHERE name='openai'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1, "重复启动不得重复插入种子行");
}

#[test]
#[serial]
fn seeds_square_row_with_dynamic_port_and_rewrites_on_change() {
    let dir = setup("square_port");
    bootstrap(&dir, 8765);

    let pool = init_db(&dir).unwrap();
    {
        let conn = pool.get_in(&UserPartition::public(&dir)).unwrap();
        let (builtin, base_url, display_name, protocol): (i64, String, String, String) = conn
            .query_row(
                "SELECT builtin, base_url, display_name, protocol FROM providers WHERE name='square'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(builtin, 1, "square 行为 builtin");
        assert_eq!(base_url, "http://127.0.0.1:8765/square-gw/v1");
        assert_eq!(display_name, "平台内置");
        assert_eq!(protocol, "openai");
    }
    drop(pool);

    // 端口变更 → square 行 base_url 重写（D11 例外），其余 builtin 行不受影响。
    bootstrap(&dir, 9000);

    let pool = init_db(&dir).unwrap();
    let conn = pool.get_in(&UserPartition::public(&dir)).unwrap();
    let base_url: String = conn
        .query_row(
            "SELECT base_url FROM providers WHERE name='square'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(base_url, "http://127.0.0.1:9000/square-gw/v1");
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM providers WHERE name='square'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1, "端口重写不重复插行");
    let dashscope_base: String = conn
        .query_row(
            "SELECT base_url FROM providers WHERE name='dashscope'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        dashscope_base,
        "https://dashscope.aliyuncs.com/compatible-mode/v1"
    );
}
