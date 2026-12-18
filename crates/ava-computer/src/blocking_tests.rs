//! `blocking` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[tokio::test]
async fn returns_job_result() {
    let result = run_blocking(|| Ok(7u32)).await;
    assert_eq!(result, Ok(7));
}

#[tokio::test]
async fn forwards_job_error() {
    let result = run_blocking(|| Err::<u32, _>("boom".to_string())).await;
    assert_eq!(result, Err("boom".to_string()));
}
