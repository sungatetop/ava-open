//! `transcribe` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::sync::Arc;

use super::WarmCache;
use crate::stt::SttError;

#[test]
fn warm_cache_loads_once_until_invalidated() {
    let cache = WarmCache::new();
    let mut loads = 0_u32;
    let first = cache
        .get_or_init(|| {
            loads += 1;
            Ok::<_, SttError>(Arc::new(1_u8))
        })
        .expect("first init");
    let second = cache
        .get_or_init(|| {
            loads += 1;
            Ok::<_, SttError>(Arc::new(2_u8))
        })
        .expect("second init");
    assert_eq!(loads, 1, "second get_or_init must not trigger reload");
    assert!(Arc::ptr_eq(&first, &second), "cache hit must reuse value");

    cache.invalidate();
    let third = cache
        .get_or_init(|| {
            loads += 1;
            Ok::<_, SttError>(Arc::new(3_u8))
        })
        .expect("rebuild after invalidate");
    assert_eq!(loads, 2, "invalidate must force a rebuild");
    assert!(!Arc::ptr_eq(&first, &third));
}

#[test]
fn warm_cache_cached_reflects_state() {
    let cache = WarmCache::new();
    assert!(cache.cached().is_none(), "empty cache reads as None");
    let value = cache
        .get_or_init(|| Ok::<_, SttError>(Arc::new(9_u8)))
        .expect("init");
    let cached = cache.cached().expect("cached value");
    assert!(Arc::ptr_eq(&value, &cached), "cached() returns the same value");
    cache.invalidate();
    assert!(cache.cached().is_none(), "invalidated cache reads as None");
}

#[test]
fn warm_cache_failed_init_is_not_cached() {
    let cache = WarmCache::new();
    let mut attempts = 0_u32;
    let first = cache.get_or_init(|| {
        attempts += 1;
        Err(SttError::ModelNotReady("boom".to_owned()))
    });
    assert!(first.is_err(), "first init fails");
    let second = cache
        .get_or_init(|| {
            attempts += 1;
            Ok::<_, SttError>(Arc::new(7_u8))
        })
        .expect("second init");
    assert_eq!(attempts, 2, "failed init must not be cached");
    assert_eq!(*second, 7);
}
