//! `transport` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use std::sync::{Arc, Mutex};

#[test]
fn backoff_doubles_and_caps() {
    let policy = DEFAULT_RETRY_POLICY;
    assert_eq!(policy.backoff(0), Duration::from_millis(500));
    assert_eq!(policy.backoff(1), Duration::from_secs(1));
    assert_eq!(policy.backoff(2), Duration::from_secs(2));
    assert_eq!(policy.backoff(3), Duration::from_secs(4));
    assert_eq!(policy.backoff(10), policy.max_delay);
}

#[test]
fn backoff_jittered_within_cap() {
    let policy = DEFAULT_RETRY_POLICY;
    for attempt in 0..4u32 {
        assert!(policy.backoff_jittered(attempt) <= policy.backoff(attempt));
    }
}

#[test]
fn parse_retry_after_seconds_and_clamp() {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(reqwest::header::RETRY_AFTER, "2".parse().unwrap());
    assert_eq!(parse_retry_after(&headers), Some(Duration::from_secs(2)));
    headers.insert(reqwest::header::RETRY_AFTER, "3600".parse().unwrap());
    assert_eq!(parse_retry_after(&headers), Some(MAX_RETRY_AFTER));
    headers.insert(reqwest::header::RETRY_AFTER, "soon".parse().unwrap());
    assert_eq!(parse_retry_after(&headers), None);
    assert_eq!(parse_retry_after(&reqwest::header::HeaderMap::new()), None);
}

#[test]
fn retryable_status_classification() {
    for status in [408, 429, 500, 502, 503, 504, 529] {
        let err = ApiError::Provider { status, message: "x".into(), body: String::new() };
        assert!(err.is_retryable(), "HTTP {status} 应可重试");
    }
    for status in [400, 401, 403, 404, 422] {
        let err = ApiError::Provider { status, message: "x".into(), body: String::new() };
        assert!(!err.is_retryable(), "HTTP {status} 不应重试");
    }
    assert!(!ApiError::StreamEnded.is_retryable());
    // 流空闲超时可经流级重试（整请求重建重发）恢复，不再是一次超时即终局。
    assert!(
        ApiError::StreamIdleTimeout { idle_secs: 120 }.is_retryable(),
        "流空闲超时应可重试"
    );
}

#[test]
fn first_byte_timeout_scales_with_prompt() {
    let floor = Duration::from_secs(120);
    let per_token = Duration::from_millis(2);
    // 小 prompt：贴下限。
    assert_eq!(first_byte_timeout_with(floor, per_token, 1_000), floor);
    // 100K prompt：2ms/token = 200s，超过下限。
    assert_eq!(
        first_byte_timeout_with(floor, per_token, 100_000),
        Duration::from_secs(200)
    );
    // 超大规模饱和乘法不 panic（tokens 截断在 4M）。
    assert_eq!(
        first_byte_timeout_with(floor, per_token, u32::MAX),
        per_token.saturating_mul(4_000_000)
    );
}

#[test]
fn body_scale_tokens_estimates_by_bytes() {
    let small = serde_json::json!({ "messages": ["hello"] });
    let big = serde_json::json!({ "messages": ["x".repeat(40_000)] });
    assert!(body_scale_tokens(&small) < 100, "{}", body_scale_tokens(&small));
    assert!(body_scale_tokens(&big) > 9_000, "{}", body_scale_tokens(&big));
}

#[tokio::test]
async fn idle_stream_errors_when_no_data() {
    use futures_util::StreamExt;
    let mut stream = IdleTimeoutStream::new(
        futures_util::stream::pending::<reqwest::Result<bytes::Bytes>>(),
        Duration::from_millis(50),
        Duration::from_secs(120),
    );
    let started = std::time::Instant::now();
    let item = stream.next().await.expect("空闲超时应产出错误项");
    let err = item.expect_err("无数据流应以空闲超时错误落定");
    assert!(matches!(err, ApiError::StreamIdleTimeout { .. }), "{err}");
    assert!(err.to_string().contains("空闲超时"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(5), "应按阈值及时落定");
}

#[tokio::test]
async fn idle_stream_resets_timer_on_data() {
    use futures_util::StreamExt;
    // 每 10ms 产出一个 chunk（间隔远小于 50ms 空闲阈值），共 5 个后正常结束。
    let chunks = futures_util::stream::unfold(0u32, |i| async move {
        if i >= 5 {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        Some((Ok::<_, reqwest::Error>(bytes::Bytes::new()), i + 1))
    });
    let mut stream = IdleTimeoutStream::new(chunks, Duration::from_millis(50), Duration::from_secs(120));
    let mut received = 0;
    while let Some(item) = stream.next().await {
        assert!(item.is_ok(), "chunk 间隔未超阈值，不应报空闲超时: {item:?}");
        received += 1;
    }
    assert_eq!(received, 5);
}

#[tokio::test]
async fn first_byte_budget_governs_before_first_chunk() {
    use futures_util::StreamExt;
    // 首字节预算 50ms 远小于流中空闲 10s：无数据时应在 ~50ms 落定（而非 10s）。
    let mut stream = IdleTimeoutStream::new(
        futures_util::stream::pending::<reqwest::Result<bytes::Bytes>>(),
        Duration::from_millis(50),
        Duration::from_secs(10),
    );
    let started = std::time::Instant::now();
    let item = stream.next().await.expect("首字节超时应产出错误项");
    let err = item.expect_err("无数据流应以首字节超时落定");
    assert!(matches!(err, ApiError::StreamIdleTimeout { .. }), "{err}");
    assert!(started.elapsed() < Duration::from_secs(5), "应按首字节预算及时落定");
}

#[tokio::test]
async fn idle_budget_governs_after_first_chunk() {
    use futures_util::StreamExt;
    // 首 chunk 在 10ms 到达（首字节预算 10s 内），此后静默：流中空闲 50ms 生效，
    // 总耗时远小于首字节预算 → 证明首字节到达后计时已切换。
    let chunks = futures_util::stream::once(async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        Ok::<_, reqwest::Error>(bytes::Bytes::new())
    })
    .chain(futures_util::stream::pending());
    let mut stream =
        IdleTimeoutStream::new(chunks, Duration::from_secs(10), Duration::from_millis(50));
    let started = std::time::Instant::now();
    let first = stream.next().await.expect("首个 chunk 应正常产出");
    assert!(first.is_ok(), "{first:?}");
    let item = stream.next().await.expect("静默后应产出错误项");
    let err = item.expect_err("流中空闲超时应落定");
    assert!(matches!(err, ApiError::StreamIdleTimeout { .. }), "{err}");
    assert!(started.elapsed() < Duration::from_secs(5), "首字节后应按空闲阈值落定");
}

// ---------------------------------------------------------------------------
// RetryingEventStream（流消费级整请求重建重试）
// ---------------------------------------------------------------------------

/// 测试用事件流形态（Unpin + 'static + Send）。
type MockEvents = Pin<Box<dyn Stream<Item = Result<StreamEvent>> + Send>>;

fn script_stream(events: Vec<Result<StreamEvent>>) -> MockEvents {
    Box::pin(futures_util::stream::iter(events))
}

/// 微退避策略（测试不等待真实退避时长）。
fn tiny_policy() -> RetryPolicy {
    RetryPolicy {
        max_retries: 2,
        base_delay: Duration::from_millis(1),
        max_delay: Duration::from_millis(2),
    }
}

fn script_pool(scripts: Vec<Result<MockEvents>>) -> Arc<Mutex<VecDeque<Result<MockEvents>>>> {
    Arc::new(Mutex::new(VecDeque::from(scripts)))
}

fn pool_make(
    pool: Arc<Mutex<VecDeque<Result<MockEvents>>>>,
) -> impl FnMut() -> BoxFuture<'static, Result<MockEvents>> + Send + 'static {
    move || {
        let pool = Arc::clone(&pool);
        Box::pin(async move { pool.lock().unwrap().pop_front().unwrap_or(Err(ApiError::StreamEnded)) })
    }
}

#[tokio::test]
async fn retrying_stream_synthesizes_notice_then_rebuilds() {
    use futures_util::StreamExt;
    let pool = script_pool(vec![
        Ok(script_stream(vec![
            Ok(StreamEvent::MessageStart),
            Err(ApiError::StreamIdleTimeout { idle_secs: 120 }),
        ])),
        Ok(script_stream(vec![Ok(StreamEvent::MessageStop)])),
    ]);
    let mut make = pool_make(Arc::clone(&pool));
    let first = make().await.unwrap();
    let mut stream = RetryingEventStream::new(first, make, tiny_policy());

    let notice = stream.next().await.unwrap().unwrap();
    assert!(
        matches!(notice, StreamEvent::MessageStart),
        "原尝试已产出的事件应先透传: {notice:?}"
    );
    let notice = stream.next().await.unwrap().unwrap();
    assert!(
        matches!(
            notice,
            StreamEvent::Retrying { attempt: 1, max_retries: 2, ref reason, .. }
                if reason.as_str() == "响应超时"
        ),
        "{notice:?}"
    );
    assert!(
        matches!(stream.next().await.unwrap().unwrap(), StreamEvent::MessageStop),
        "重建成功后应产出新尝试的事件"
    );
    assert!(stream.next().await.is_none(), "重建成功后流应正常收尾");
    assert!(pool.lock().unwrap().is_empty(), "应恰好重建一次");
}

#[tokio::test]
async fn retrying_stream_gives_up_after_budget() {
    use futures_util::StreamExt;
    // 首次 + 2 次重试全部失败：每次失败前发合成事件，耗尽后错误原样上抛。
    let pool = script_pool(
        (0..3)
            .map(|_| Ok(script_stream(vec![Err(ApiError::StreamIdleTimeout { idle_secs: 120 })])))
            .collect(),
    );
    let mut make = pool_make(Arc::clone(&pool));
    let first = make().await.unwrap();
    let mut stream = RetryingEventStream::new(first, make, tiny_policy());

    for attempt in 1..=2u32 {
        let item = stream.next().await.unwrap().unwrap();
        assert!(
            matches!(item, StreamEvent::Retrying { attempt: a, .. } if a == attempt),
            "{item:?}"
        );
    }
    let err = stream.next().await.unwrap().expect_err("耗尽后应上抛最后一次错误");
    assert!(matches!(err, ApiError::StreamIdleTimeout { .. }), "{err}");
    assert!(stream.next().await.is_none());
    assert!(pool.lock().unwrap().is_empty(), "预算耗尽不应再重建");
}

#[tokio::test]
async fn retrying_stream_passes_through_non_retryable() {
    use futures_util::StreamExt;
    let pool = script_pool(vec![
        Ok(script_stream(vec![Err(ApiError::InvalidSseFrame("bad".into()))])),
        Ok(script_stream(vec![Ok(StreamEvent::MessageStop)])),
    ]);
    let mut make = pool_make(Arc::clone(&pool));
    let first = make().await.unwrap();
    let mut stream = RetryingEventStream::new(first, make, tiny_policy());

    let err = stream.next().await.unwrap().expect_err("不可重试错误应原样上抛");
    assert!(matches!(err, ApiError::InvalidSseFrame(_)), "{err}");
    assert!(stream.next().await.is_none(), "不可重试错误后流应结束");
    assert_eq!(pool.lock().unwrap().len(), 1, "不可重试错误不应触发重建");
}

#[tokio::test]
async fn retrying_stream_retries_establishment_failure() {
    use futures_util::StreamExt;
    // 第 2 次尝试的请求建立失败（503），同一重试预算内继续第 3 次并成功。
    let pool = script_pool(vec![
        Ok(script_stream(vec![Err(ApiError::StreamIdleTimeout { idle_secs: 120 })])),
        Err(ApiError::Provider {
            status: 503,
            message: "overloaded".into(),
            body: String::new(),
        }),
        Ok(script_stream(vec![Ok(StreamEvent::MessageStop)])),
    ]);
    let mut make = pool_make(Arc::clone(&pool));
    let first = make().await.unwrap();
    let mut stream = RetryingEventStream::new(first, make, tiny_policy());

    for attempt in 1..=2u32 {
        let item = stream.next().await.unwrap().unwrap();
        assert!(
            matches!(item, StreamEvent::Retrying { attempt: a, .. } if a == attempt),
            "{item:?}"
        );
    }
    assert!(
        matches!(stream.next().await.unwrap().unwrap(), StreamEvent::MessageStop),
        "第 3 次尝试应成功收尾"
    );
    assert!(stream.next().await.is_none());
}
