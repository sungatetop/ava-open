//! `input_gap` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use super::InputGap;

/// mock 探测：按调用次数返回预设的空闲时长序列（末项复用）。
fn probe_from(values: &'static [u64]) -> Arc<dyn Fn() -> Option<u64> + Send + Sync> {
    let index = Arc::new(AtomicU64::new(0));
    Arc::new(move || {
        let i = index.fetch_add(1, Ordering::SeqCst) as usize;
        let value = values[i.min(values.len() - 1)];
        Some(value)
    })
}

#[tokio::test]
async fn already_quiet_returns_immediately() {
    let gap = InputGap::new()
        .with_probe(probe_from(&[5_000]))
        .with_timings(800, 3_000, 10);
    assert!(gap.wait_for_quiet().await.is_ok());
}

#[tokio::test]
async fn waits_until_user_goes_quiet() {
    // 前两次活跃（10ms），随后静默（5000ms）：应在静默后放行，而非超时。
    let gap = InputGap::new()
        .with_probe(probe_from(&[10, 10, 5_000]))
        .with_timings(800, 3_000, 10);
    assert!(gap.wait_for_quiet().await.is_ok());
}

#[tokio::test]
async fn continuous_activity_times_out_with_user_active() {
    let gap = InputGap::new()
        .with_probe(probe_from(&[10]))
        .with_timings(800, 60, 10);
    let err = gap.wait_for_quiet().await.unwrap_err();
    assert!(err.starts_with("USER_ACTIVE:"), "err: {err}");
    assert!(err.contains("Retry this action"), "err: {err}");
}

#[tokio::test]
async fn unknown_idle_fails_open() {
    // 探测失败（None）→ fail-open 立即放行，不等待也不报错。
    let gap = InputGap::new().with_probe(Arc::new(|| None)).with_timings(800, 60, 10);
    assert!(gap.wait_for_quiet().await.is_ok());
}
