//! 传输层共享设施：HTTP 客户端构造与瞬时错误重试（429/5xx/超时退避）。
//!
//! 重试边界分两级：
//! - **请求建立级**（[`send_with_retry`]）：覆盖「请求发送 + 响应头返回」阶段
//!   （非 2xx 状态码可安全重发）；
//! - **流消费级**（[`retrying_stream`]）：流式响应消费阶段的可重试错误（空闲
//!   超时/连接重置/截断）触发**整请求重建重发**（对齐 dsh `llm/retry-started`），
//!   重试前产出 [`crate::StreamEvent::Retrying`] 合成事件供消费方重置部分状态；
//!   耗尽后错误经流上抛，由上层会话循环落定终局。

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::task::Poll;
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::{Stream, StreamExt};

use crate::error::{ApiError, Result};
use crate::provider::EventStream;
use crate::types::StreamEvent;

/// 非流式请求总超时：防连接/生成无限挂起（流式不加总超时，空闲检测由
/// [`response_stream`] 的空闲超时负责）。
pub const SEND_TIMEOUT: Duration = Duration::from_secs(300);

/// 流式响应空闲超时（首字节之后）：连续该时长未收到任何字节即判定连接挂死，
/// 以 [`ApiError::StreamIdleTimeout`] 落定流，避免无限阻塞上层会话。
///
/// 取值权衡：正常 SSE 增量间隔为秒级（思考模型亦持续流出增量，Anthropic 另有
/// ping 保活）；流已建立后长时间无增量基本可断定传输挂死。思考模型在长推理
/// 链中段可产生数分钟的静默（无任何增量输出），120s 会把正常的思考期误判为
/// 挂死——对齐 dsh 默认 300s（`DEFAULT_STREAM_IDLE_TIMEOUT_MS`）。
pub const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// 空闲超时覆盖：`AVA_STREAM_IDLE_TIMEOUT_SECS`（读取失败用默认值）。
pub fn stream_idle_timeout() -> Duration {
    std::env::var("AVA_STREAM_IDLE_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(STREAM_IDLE_TIMEOUT)
}

/// 首字节等待（TTFT）下限：prompt 处理时延随规模线性增长，固定阈值是计算盲的
/// （会把慢预填充误判为挂死）。首字节预算 = max(下限, 每 token 预算 × 规模)。
///
/// 每 token 预算 [`FIRST_BYTE_PER_TOKEN`] 对应 ≈500 tok/s 的预填充下限吞吐：
/// 实测（2026-10-12）100K 级 prompt 在本地 27B 网关的预填充可超 120s
/// （等价吞吐 <833 tok/s），2ms/token 留有约 2 倍裕量。
pub const FIRST_BYTE_TIMEOUT_MIN: Duration = Duration::from_secs(120);

/// 每 token 首字节处理预算（见 [`FIRST_BYTE_TIMEOUT_MIN`] 文档）。
const FIRST_BYTE_PER_TOKEN: Duration = Duration::from_millis(2);

/// 首字节预算（环境变量可覆盖，本地慢网关调优用；读取失败用默认值）：
/// `AVA_FIRST_BYTE_TIMEOUT_MIN_SECS`（下限秒数）、`AVA_FIRST_BYTE_PER_TOKEN_US`
/// （每 token 微秒数）。
pub fn first_byte_timeout(prompt_tokens: u32) -> Duration {
    let min = std::env::var("AVA_FIRST_BYTE_TIMEOUT_MIN_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(FIRST_BYTE_TIMEOUT_MIN);
    let per_token = std::env::var("AVA_FIRST_BYTE_PER_TOKEN_US")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_micros)
        .unwrap_or(FIRST_BYTE_PER_TOKEN);
    first_byte_timeout_with(min, per_token, prompt_tokens)
}

/// 纯计算形态（测试与配置注入入口）：`max(下限, 每 token 预算 × token 数)`。
pub fn first_byte_timeout_with(min: Duration, per_token: Duration, prompt_tokens: u32) -> Duration {
    min.max(per_token.saturating_mul(prompt_tokens.min(4_000_000)))
}

/// 以渲染后的请求体规模估算 prompt token 数（bytes/4 启发式，含 base64 图片
/// 按文本口径的保守放大）。仅用于首字节超时的规模自适应，误差无妨——预算
/// 只有「量级」需要正确。
pub fn body_scale_tokens(body: &serde_json::Value) -> u32 {
    serde_json::to_vec(body)
        .map(|bytes| (bytes.len() / 4) as u32)
        .unwrap_or(0)
}

/// 默认重试策略：最多重试 3 次，指数退避 500ms → 1s → 2s（封顶 8s）。
pub const DEFAULT_RETRY_POLICY: RetryPolicy = RetryPolicy {
    max_retries: 3,
    base_delay: Duration::from_millis(500),
    max_delay: Duration::from_secs(8),
};

/// `Retry-After` 头的采纳上限（防止异常大值长时间阻塞调用方）。
const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);

/// 瞬时重试策略。
#[derive(Debug, Clone)]
pub struct RetryPolicy {
    /// 最大重试次数（不含首次请求）。
    pub max_retries: u32,
    /// 首次重试基础延迟，之后按 2^attempt 指数翻倍。
    pub base_delay: Duration,
    /// 退避延迟上限。
    pub max_delay: Duration,
}

impl RetryPolicy {
    /// 第 `attempt` 次重试的确定性退避：`base × 2^attempt` 封顶 `max_delay`（不含抖动）。
    fn backoff(&self, attempt: u32) -> Duration {
        let step = self.base_delay.saturating_mul(2u32.saturating_pow(attempt.min(16)));
        step.min(self.max_delay)
    }

    /// full jitter 抖动：`[0, backoff(attempt))`，避免并发请求同步重试。
    fn backoff_jittered(&self, attempt: u32) -> Duration {
        let cap = self.backoff(attempt).as_nanos() as u64;
        if cap == 0 {
            return Duration::ZERO;
        }
        Duration::from_nanos(rand::random::<u64>() % cap)
    }
}

/// 一次瞬时重试的通知（传输层即将退避重试时回调给上层，供 UI 呈现重试进度）。
#[derive(Debug, Clone)]
pub struct RetryNotice {
    /// 即将进行的重试序号（1 起）。
    pub attempt: u32,
    /// 重试策略的最大重试次数。
    pub max_retries: u32,
    /// 本次重试前的退避延迟（毫秒）。
    pub delay_ms: u64,
    /// 触发重试的短原因（如 "HTTP 429" / "请求超时"）。
    pub reason: String,
}

/// 重试进度监听器：传输层在每次退避睡眠前同步回调（禁止阻塞/panic）。
pub type RetryListener<'a> = &'a (dyn Fn(&RetryNotice) + Send + Sync);

/// 解析 `Retry-After` 响应头（仅支持整秒形式；HTTP-date 与缺失均返回 None）。
fn parse_retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let value = headers.get(reqwest::header::RETRY_AFTER)?.to_str().ok()?;
    let secs: u64 = value.trim().parse().ok()?;
    Some(Duration::from_secs(secs).min(MAX_RETRY_AFTER))
}

/// 统一的传输层 HTTP 客户端：连接超时 + 连接池保活，复用连接避免每请求重新握手。
pub fn transport_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .pool_idle_timeout(Duration::from_secs(90))
        .build()
        .unwrap_or_default()
}

/// 为流式响应的字节源套上两级空闲超时（首字节等待 + 流中空闲），见
/// [`IdleTimeoutStream`]。
pub(crate) fn response_stream(response: reqwest::Response, first_byte: Duration) -> IdleTimeoutStream {
    IdleTimeoutStream::new(response.bytes_stream(), first_byte, stream_idle_timeout())
}

/// 流式字节源包装：**两段计时**——首字节等待用 `first_byte` 预算（随 prompt
/// 规模自适应，见 [`first_byte_timeout`]），首个 chunk 到达后切换为每 chunk
/// 重置的 `idle`（流中空闲，固定值）。任一段超时即产出
/// [`ApiError::StreamIdleTimeout`] 错误项并结束，防止服务端静默挂死时上层
/// 会话循环无限阻塞。
pub(crate) struct IdleTimeoutStream {
    inner: Pin<Box<dyn Stream<Item = reqwest::Result<bytes::Bytes>> + Send>>,
    idle: Pin<Box<tokio::time::Sleep>>,
    /// 首字节等待预算。
    first_byte: Duration,
    /// 流中空闲超时（首字节之后生效）。
    idle_timeout: Duration,
    first_byte_done: bool,
}

impl IdleTimeoutStream {
    pub(crate) fn new(
        inner: impl Stream<Item = reqwest::Result<bytes::Bytes>> + Send + 'static,
        first_byte: Duration,
        idle_timeout: Duration,
    ) -> Self {
        Self {
            inner: Box::pin(inner),
            idle: Box::pin(tokio::time::sleep(first_byte)),
            first_byte,
            idle_timeout,
            first_byte_done: false,
        }
    }
}

impl Stream for IdleTimeoutStream {
    type Item = Result<bytes::Bytes>;

    fn poll_next(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match this.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                if this.first_byte_done {
                    this.idle
                        .as_mut()
                        .reset(tokio::time::Instant::now() + this.idle_timeout);
                } else {
                    // 首字节到达：计时切换为流中空闲。
                    this.first_byte_done = true;
                    this.idle = Box::pin(tokio::time::sleep(this.idle_timeout));
                }
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(Some(Err(e))) => Poll::Ready(Some(Err(e.into()))),
            Poll::Ready(None) => Poll::Ready(None),
            // 底层无字节可读时检查空闲计时器：到期即以超时错误落定。
            Poll::Pending => match this.idle.as_mut().poll(cx) {
                Poll::Ready(()) => {
                    let idle_secs = if this.first_byte_done {
                        this.idle_timeout
                    } else {
                        this.first_byte
                    };
                    Poll::Ready(Some(Err(ApiError::StreamIdleTimeout {
                        idle_secs: idle_secs.as_secs(),
                    })))
                }
                Poll::Pending => Poll::Pending,
            },
        }
    }
}

/// 发送一次请求，对瞬时错误（429/408/5xx/连接与超时错误）做指数退避重试。
///
/// - `build` 每次尝试重建请求（reqwest 请求体已序列化进 builder，重建即重发）；
/// - `parse_error` 把非 2xx 响应体翻译为 provider 错误（各线协议格式不同）；
/// - `Retry-After` 头优先于指数退避（封顶 [`MAX_RETRY_AFTER`]）；
/// - `on_retry` 为重试进度监听器，每次退避重试前同步回调（不需要时传 `None`）；
/// - 不可重试错误（400/401/403/422 等）立即返回，重试耗尽返回最后一次错误。
pub async fn send_with_retry(
    policy: &RetryPolicy,
    mut build: impl FnMut() -> reqwest::RequestBuilder,
    parse_error: impl Fn(u16, &str) -> ApiError,
    on_retry: Option<RetryListener<'_>>,
) -> Result<reqwest::Response> {
    let mut attempt: u32 = 0;
    loop {
        let outcome = async {
            let response =
                build().send().await.map_err(|e| (ApiError::from(e), None))?;
            let status = response.status();
            if !status.is_success() {
                let retry_after = parse_retry_after(response.headers());
                let body = response.text().await.unwrap_or_default();
                return Err((parse_error(status.as_u16(), &body), retry_after));
            }
            Ok(response)
        }
        .await;
        match outcome {
            Ok(response) => return Ok(response),
            Err((error, retry_after)) if attempt < policy.max_retries && error.is_retryable() => {
                let delay = retry_after.unwrap_or_else(|| policy.backoff_jittered(attempt));
                tracing::warn!(
                    error = %error,
                    attempt = attempt + 1,
                    delay_ms = delay.as_millis() as u64,
                    "provider transient error, retrying"
                );
                if let Some(notify) = on_retry {
                    notify(&RetryNotice {
                        attempt: attempt + 1,
                        max_retries: policy.max_retries,
                        delay_ms: delay.as_millis() as u64,
                        reason: error.retry_reason(),
                    });
                }
                tokio::time::sleep(delay).await;
                attempt += 1;
            }
            Err((error, _)) => return Err(error),
        }
    }
}

/// 流级重试包装的内部状态。
enum RetryState<S, Fut> {
    /// 当前尝试的事件流。
    Current(S),
    /// 正在重建请求（重试尝试的建立 future）。
    Establishing(Fut),
    /// 退避等待。
    Backoff(Pin<Box<tokio::time::Sleep>>),
    Done,
}

/// 流级重试包装：流消费阶段的可重试错误（[`ApiError::StreamIdleTimeout`]、
/// 连接重置/截断、5xx）触发**整请求重建重发**（对齐 dsh `llm/retry-started`）。
///
/// 重试前先产出 [`StreamEvent::Retrying`] 合成事件——原尝试已发射的部分增量
/// 作废，消费方据此重置累积状态；随后指数退避并经 `make` 重建请求。
/// 重试耗尽或不可重试错误原样上抛并由流收尾，由上层会话循环落定终局。
///
/// 重试进度**不设回调**：`make` 闭包须 `'static`，借用监听器无法跨重试尝试
/// 存活；进度统一经合成事件单源下发（消费链逐层转译为
/// `LlmStreamItem::Retrying` → `AgentEvent::ProviderRetrying` →
/// `SessionEvent::ProviderRetrying`）。
///
/// 不变量：重试的前次尝试不产生 usage 样本——`sample()` 仅在 assistant 结算
/// （`Done`）时发生，作废尝试天然无锚点污染（对齐 dsh「关闭原尝试 usage 槽位」）。
pub(crate) struct RetryingEventStream<S, F> {
    policy: RetryPolicy,
    /// 已进行的重试次数（不含首次）。
    attempt: u32,
    /// 整请求重建闭包（每次尝试完整走「发送 → 构造事件流」）。
    make: F,
    state: RetryState<S, BoxFuture<'static, Result<S>>>,
    /// 待发射的合成事件（Retrying 通知优先于新尝试的事件流）。
    pending: VecDeque<StreamEvent>,
}

impl<S, F> RetryingEventStream<S, F>
where
    S: Stream<Item = Result<StreamEvent>> + Send + Unpin + 'static,
    F: FnMut() -> BoxFuture<'static, Result<S>> + Send + Unpin + 'static,
{
    pub(crate) fn new(first: S, make: F, policy: RetryPolicy) -> Self {
        Self {
            policy,
            attempt: 0,
            make,
            state: RetryState::Current(first),
            pending: VecDeque::new(),
        }
    }

    /// 可重试错误的重试判定与状态迁移；不可重试/耗尽返回 `Err` 原错误。
    fn on_error(&mut self, error: ApiError) -> Result<()> {
        if error.is_retryable() && self.attempt < self.policy.max_retries {
            let delay = self.policy.backoff_jittered(self.attempt);
            let attempt = self.attempt + 1;
            let max_retries = self.policy.max_retries;
            let delay_ms = delay.as_millis() as u64;
            let reason = error.retry_reason();
            tracing::warn!(
                error = %error,
                attempt,
                delay_ms,
                "provider stream error, retrying with fresh request"
            );
            self.pending.push_back(StreamEvent::Retrying { attempt, max_retries, delay_ms, reason });
            self.attempt += 1;
            self.state = RetryState::Backoff(Box::pin(tokio::time::sleep(delay)));
            return Ok(());
        }
        self.state = RetryState::Done;
        Err(error)
    }
}

impl<S, F> Stream for RetryingEventStream<S, F>
where
    S: Stream<Item = Result<StreamEvent>> + Send + Unpin + 'static,
    F: FnMut() -> BoxFuture<'static, Result<S>> + Send + Unpin + 'static,
{
    type Item = Result<StreamEvent>;

    fn poll_next(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        loop {
            if let Some(event) = this.pending.pop_front() {
                return Poll::Ready(Some(Ok(event)));
            }
            match &mut this.state {
                RetryState::Current(stream) => match stream.poll_next_unpin(cx) {
                    Poll::Ready(Some(Ok(event))) => return Poll::Ready(Some(Ok(event))),
                    Poll::Ready(Some(Err(e))) => {
                        if let Err(fatal) = this.on_error(e) {
                            return Poll::Ready(Some(Err(fatal)));
                        }
                    }
                    Poll::Ready(None) => {
                        this.state = RetryState::Done;
                        return Poll::Ready(None);
                    }
                    Poll::Pending => return Poll::Pending,
                },
                RetryState::Establishing(fut) => match fut.as_mut().poll(cx) {
                    Poll::Ready(Ok(stream)) => this.state = RetryState::Current(stream),
                    Poll::Ready(Err(e)) => {
                        // 重试尝试建立失败：同一重试预算内继续退避重试。
                        if let Err(fatal) = this.on_error(e) {
                            return Poll::Ready(Some(Err(fatal)));
                        }
                    }
                    Poll::Pending => return Poll::Pending,
                },
                RetryState::Backoff(sleep) => match sleep.as_mut().poll(cx) {
                    Poll::Ready(()) => {
                        let fut = (this.make)();
                        this.state = RetryState::Establishing(fut);
                    }
                    Poll::Pending => return Poll::Pending,
                },
                RetryState::Done => return Poll::Ready(None),
            }
        }
    }
}

/// 组装流级重试事件流：`first` 为已建立的首次尝试，`make` 为后续重试的整请求
/// 重建闭包。各线协议 `stream_message` 的统一出口。
pub(crate) fn retrying_stream<S, F>(first: S, make: F) -> EventStream
where
    S: Stream<Item = Result<StreamEvent>> + Send + Unpin + 'static,
    F: FnMut() -> BoxFuture<'static, Result<S>> + Send + Unpin + 'static,
{
    Box::new(RetryingEventStream::new(first, make, DEFAULT_RETRY_POLICY))
}

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
