//! 启动引导：内置供应商种子（幂等 upsert）。
//!
//! 旧 `providers.models` JSON → `models` 表一次性平移已在 v14 前完成并随
//! v14 删除 JSON 列而摘除（开发期无存量用户；如需回滚需从 `models` 表反推）。

use std::path::Path;

use ava_harness::transcript::UserPartition;

use super::provider_catalog::{seed_builtin_providers, seed_square_provider};
use crate::db::DbPool;
use crate::square_models::gateway_base_url;

/// 启动引导入口（main 在 `ProviderStore::load` 之前调用）。
///
/// `port`：本实例监听端口（`AVA_SERVER_PORT`），square 行 base_url 依赖它
/// （D11：`http://127.0.0.1:{port}/square-gw/v1`，端口变化启动期即重写）。
///
/// 启动期尚未登录，种子统一落公共根分区（登录后由 `square_models` 注入用户库）。
pub fn bootstrap(data_dir: &Path, port: u16) {
    let pool = match init_pool(data_dir) {
        Ok(p) => p,
        Err(e) => panic!("初始化 user.db 失败: {e}"),
    };
    let partition = UserPartition::public(data_dir);
    if let Err(e) = seed_builtin_providers(&partition, &pool) {
        eprintln!("内置供应商种子失败: {e}");
    }
    // square 行（平台内置模型代理）：不进静态种子表，以实际端口写入 / 重写。
    if let Err(e) = seed_square_provider(&partition, &pool, &gateway_base_url(port)) {
        eprintln!("square 供应商种子失败: {e}");
    }
}

fn init_pool(data_dir: &Path) -> Result<DbPool, String> {
    crate::db::init_db(data_dir)
}

#[cfg(test)]
#[path = "bootstrap_tests.rs"]
mod tests;
