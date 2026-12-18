//! CUA 窗口实时预览订阅管线（ADR-015）：cua-preview 悬浮窗的事件契约与捕获调度。
//!
//! 契约（经 `/ws/events` 广播，事件 `type` 以 `cua_preview_` 前缀，字段
//! camelCase；帧数据仅存内存，不落盘——ADR-015 基线决议）：
//!
//! - `cua_preview_started` `{ windowKey, title, pid, width, height, appId, windowTitle }`
//!   —— 前端据此创建/重建预览窗并锁定宽高比；
//! - `cua_preview_frame` `{ windowKey, seq, jpeg, width, height, originalWidth, originalHeight, title }`
//!   —— 流式帧（JPEG base64，服务端已等比缩至长边 ≤720），`seq` 单调递增；
//! - `cua_preview_failed` `{ windowKey, reason }` —— 可恢复失败态
//!   （`minimized` / `capture_error`）；帧恢复后自动回到流式，无需重建订阅；
//! - `cua_preview_stopped` `{ windowKey, reason }` —— 终态关闭，`reason` ∈
//!   `closed`（窗口销毁）| `owner_changed`（hwnd 被他进程复用，ADR-008 D11）|
//!   `idle`（空闲超时）| `turn_end`（回合结束倒计时到期）| `disabled`
//!   （preview_enabled 关闭）| `dismissed`（用户关闭预览窗）；
//! - `cua_preview_evicted` `{ windowKey, reason: "lru" }` —— 超出并发上限被
//!   最久未访问驱逐（ADR-008 D12）；
//! - `cua_preview_pinned` `{ windowKey, pinned }` —— 用户钉住/取消钉住（悬浮窗
//!   固定按钮）：钉住期间豁免空闲超时、回合结束倒计时与 LRU 驱逐。
//!
//! 生命周期（ADR-008 D6/D7/D12）：窗口定向 CUA 操作成功才开启订阅（工具
//! access 钩子上报，deny 短路与失败不开启）；空闲 60s 关闭；回合结束（RunEnd）
//! 全体进入 10s 倒计时——倒计时在下回合开始时继续而非重置，期间再次访问该
//! 窗口恢复正常空闲计时；并发预览上限 3，低于最小窗口尺寸（80px）不开启。
//! 钉住的订阅不受上述计时与 LRU 驱逐约束，仅用户手动关闭、窗口销毁或开关
//! 关闭时终止；取消钉住即从当前时刻重新计时。时长可经 `AVA_PREVIEW_IDLE_SECS`
//! / `AVA_PREVIEW_LINGER_SECS` 覆盖。
//!
//! 重试/关闭走 REST：`POST /v1/computer-use/previews/{windowKey}/retry`
//! （按登记的 app_id/window_title 重新定位并重建订阅）、
//! `DELETE /v1/computer-use/previews/{windowKey}`（dismiss）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde_json::{json, Value};
use tokio::sync::broadcast::Sender;

use ava_computer::preview::{capture_preview_frame, resolve_window, FrameFailure, PreviewFrame, PreviewWindow};
use ava_computer::{WindowAccess, WindowAccessHook};

/// 并发预览上限（ADR-008 D12）。
pub const MAX_CONCURRENT_PREVIEWS: usize = 3;
/// 最小窗口尺寸：任一边低于该值不开启预览（ADR-015 D7）。
pub const MIN_WINDOW_SIZE: u32 = 80;
/// 帧间隔（2 fps）。
pub const FRAME_INTERVAL: Duration = Duration::from_millis(500);
/// 周期巡检间隔（空闲/倒计时到期与开关联动检查）。
pub const TICK_INTERVAL: Duration = Duration::from_secs(1);

/// 预览计时参数（生产值对齐 ADR-008 D6；测试注入短时长驱动状态机）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewTimings {
    /// 空闲超时：距最近一次访问超过该时长即关闭（D6：60s）。
    pub idle_timeout: Duration,
    /// 回合结束倒计时：RunEnd 后全体预览在该时长内未被再次访问即关闭（D6：10s）。
    pub turn_end_linger: Duration,
}

impl Default for PreviewTimings {
    fn default() -> Self {
        Self {
            idle_timeout: Duration::from_secs(60),
            turn_end_linger: Duration::from_secs(10),
        }
    }
}

impl PreviewTimings {
    /// 生产计时参数：默认值可用环境变量覆盖——`AVA_PREVIEW_IDLE_SECS`（空闲
    /// 超时）、`AVA_PREVIEW_LINGER_SECS`（回合结束倒计时），缺失/非法/0 回落
    /// 默认值（与既有 `AVA_STREAM_IDLE_TIMEOUT_SECS` 同风格）。
    pub fn from_env() -> Self {
        let defaults = Self::default();
        Self {
            idle_timeout: env_secs("AVA_PREVIEW_IDLE_SECS", defaults.idle_timeout),
            turn_end_linger: env_secs("AVA_PREVIEW_LINGER_SECS", defaults.turn_end_linger),
        }
    }
}

/// 读取秒级时长环境变量（缺失/非法/0 回落 `fallback`）。
fn env_secs(name: &str, fallback: Duration) -> Duration {
    std::env::var(name)
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|secs| *secs > 0)
        .map(Duration::from_secs)
        .unwrap_or(fallback)
}

/// 预览开关查询（读 computer-use-settings 的 `preview_enabled`，D9）。
pub type EnabledGate = Arc<dyn Fn() -> bool + Send + Sync>;

/// 单个预览订阅的状态（`window_key` 为 map 键，即 `w{hwnd}`；hwnd 本身仅编码
/// 在键内，终态判定用 pid 而非 hwnd——订阅期句柄复用即 owner 变更）。
struct PreviewEntry {
    pid: u32,
    title: String,
    /// 登记时的定位线索（重试重建用）。
    app_id: Option<String>,
    window_title: Option<String>,
    last_access: Instant,
    /// 回合结束倒计时截止时刻（D6：下回合开始继续，不重置）。
    countdown_deadline: Option<Instant>,
    /// 失败态去重：仅状态跃迁时发 `cua_preview_failed`。
    failed: bool,
    /// 用户钉住（悬浮窗固定按钮）：豁免空闲/回合结束计时与 LRU 驱逐。
    pinned: bool,
    seq: u64,
    /// 停止标志：捕获循环每轮检查，false 即退出。
    live: Arc<AtomicBool>,
}

#[derive(Default)]
struct PreviewInner {
    entries: HashMap<String, PreviewEntry>,
}

/// 预览管理器：登记（工具 access 钩子）、帧捕获循环、生命周期巡检、事件广播。
///
/// 克隆共享同一状态；钩子入口 [`Self::notify_access`] 同步返回，窗口枚举与
/// 注册转异步任务。
#[derive(Clone)]
pub struct CuaPreviewManager {
    inner: Arc<Mutex<PreviewInner>>,
    events: Arc<Sender<Value>>,
    enabled_gate: EnabledGate,
    timings: PreviewTimings,
}

impl CuaPreviewManager {
    /// 构造管理器（生产计时参数，环境变量可覆盖）。
    pub fn new(events: Sender<Value>, enabled_gate: EnabledGate) -> Self {
        Self::with_timings(events, enabled_gate, PreviewTimings::from_env())
    }

    /// 构造管理器（注入计时参数，测试用）。
    pub fn with_timings(
        events: Sender<Value>,
        enabled_gate: EnabledGate,
        timings: PreviewTimings,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(PreviewInner::default())),
            events: Arc::new(events),
            enabled_gate,
            timings,
        }
    }

    /// 工具访问钩子入口（ADR-008 D7）：转发窗口访问；开关关闭时直接忽略。
    pub fn access_hook(&self) -> WindowAccessHook {
        let manager = self.clone();
        Arc::new(move |access| manager.notify_access(access.clone()))
    }

    /// 登记一次窗口访问：窗口枚举转阻塞任务，成功后注册/续期。
    pub fn notify_access(&self, access: WindowAccess) {
        if !(self.enabled_gate)() {
            return;
        }
        let manager = self.clone();
        let window_title = access.window_title.clone();
        let app_id = access.app_id.clone();
        tokio::spawn(async move {
            let resolved =
                tokio::task::spawn_blocking(move || resolve_window(window_title.as_deref(), app_id.as_deref()))
                    .await;
            match resolved {
                Ok(Ok(window)) => manager.register(window, access),
                Ok(Err(error)) => {
                    tracing::debug!(target: "cua_preview", %error, "preview: window resolve failed");
                }
                Err(error) => {
                    tracing::debug!(target: "cua_preview", %error, "preview: resolve task failed");
                }
            }
        });
    }

    /// 注册/续期预览（D7 最小尺寸过滤、D12 LRU 驱逐），并启动捕获循环。
    fn register(&self, window: PreviewWindow, access: WindowAccess) {
        if !self.register_entry(&window, &access) {
            return;
        }
        let key = window_key(window.hwnd);
        let live = {
            let inner = self.lock();
            inner
                .entries
                .get(&key)
                .map(|entry| Arc::clone(&entry.live))
        };
        let Some(live) = live else {
            return;
        };
        let manager = self.clone();
        tokio::spawn(manager.run_capture_loop(key, window.hwnd, live));
    }

    /// 插入/续期订阅条目并发 `cua_preview_started`；低于最小尺寸或开关关闭
    /// 时返回 false（不开启）。测试直接调用以绕过捕获循环。
    pub(crate) fn register_entry(&self, window: &PreviewWindow, access: &WindowAccess) -> bool {
        if !(self.enabled_gate)() {
            return false;
        }
        if window.width < MIN_WINDOW_SIZE || window.height < MIN_WINDOW_SIZE {
            tracing::debug!(target: "cua_preview", hwnd = window.hwnd, width = window.width, height = window.height, "preview: window below minimum size");
            return false;
        }
        let key = window_key(window.hwnd);
        let mut inner = self.lock();
        if let Some(entry) = inner.entries.get_mut(&key) {
            // 已在订阅中：续期（刷新身份与空闲计时，清除回合结束倒计时，D6）。
            entry.title = window.title.clone();
            entry.pid = window.pid;
            entry.app_id = access.app_id.clone();
            entry.window_title = access.window_title.clone();
            entry.last_access = Instant::now();
            entry.countdown_deadline = None;
            return true;
        }
        while inner.entries.len() >= MAX_CONCURRENT_PREVIEWS {
            let Some(victim) = lru_victim(&inner.entries, &key) else {
                break;
            };
            let Some(entry) = inner.entries.remove(&victim) else {
                break;
            };
            entry.live.store(false, Ordering::Release);
            self.emit(evicted_event(&victim));
        }
        inner.entries.insert(
            key,
            PreviewEntry {
                pid: window.pid,
                title: window.title.clone(),
                app_id: access.app_id.clone(),
                window_title: access.window_title.clone(),
                last_access: Instant::now(),
                countdown_deadline: None,
                failed: false,
                pinned: false,
                seq: 0,
                live: Arc::new(AtomicBool::new(true)),
            },
        );
        self.emit(started_event(window, access));
        true
    }

    /// 单窗口捕获循环：按帧间隔抓帧上报；订阅被移除/停止即退出。
    async fn run_capture_loop(self, key: String, hwnd: isize, live: Arc<AtomicBool>) {
        let mut interval = tokio::time::interval(FRAME_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            if !live.load(Ordering::Acquire) {
                return;
            }
            let outcome = tokio::task::spawn_blocking(move || capture_preview_frame(hwnd)).await;
            let outcome = match outcome {
                Ok(outcome) => outcome,
                Err(error) => Err(FrameFailure::Capture(error.to_string())),
            };
            if !self.on_frame(&key, outcome) {
                return;
            }
        }
    }

    /// 处理一帧结果：成功上报帧（比对 pid 检测所有者变更，ADR-008 D11）；
    /// `Closed` 终态移除；其余失败进入失败态（跃迁去重）。返回 false 表示
    /// 订阅已终止。测试直接调用以绕过真实捕获。
    pub(crate) fn on_frame(&self, key: &str, outcome: Result<PreviewFrame, FrameFailure>) -> bool {
        let mut inner = self.lock();
        let Some(entry) = inner.entries.get_mut(key) else {
            return false;
        };
        if !entry.live.load(Ordering::Acquire) {
            return false;
        }
        match outcome {
            Ok(frame) => {
                if frame.pid != entry.pid {
                    entry.live.store(false, Ordering::Release);
                    inner.entries.remove(key);
                    self.emit(stopped_event(key, "owner_changed"));
                    return false;
                }
                entry.title = frame.title.clone();
                let seq = entry.seq;
                entry.seq += 1;
                entry.failed = false;
                self.emit(frame_event(key, &frame, seq));
            }
            Err(FrameFailure::Closed) => {
                entry.live.store(false, Ordering::Release);
                inner.entries.remove(key);
                self.emit(stopped_event(key, "closed"));
                return false;
            }
            Err(failure) => {
                if !entry.failed {
                    entry.failed = true;
                    self.emit(failed_event(key, failure_reason(&failure)));
                }
            }
        }
        true
    }

    /// 回合结束（ADR-008 D6）：全体预览进入倒计时；已在倒计时的不重置。
    /// 钉住的订阅不参与倒计时（取消钉住时从该时刻重新计时）。
    pub fn on_turn_end(&self) {
        let deadline = Instant::now() + self.timings.turn_end_linger;
        let mut inner = self.lock();
        for entry in inner.entries.values_mut() {
            if entry.pinned {
                continue;
            }
            if entry.countdown_deadline.is_none() {
                entry.countdown_deadline = Some(deadline);
            }
        }
    }

    /// 周期巡检：开关关闭则停全部（`disabled`）；到期（空闲/倒计时）逐个关闭。
    pub fn tick(&self) {
        if !(self.enabled_gate)() {
            self.stop_all("disabled");
            return;
        }
        let now = Instant::now();
        let expired: Vec<(String, &'static str)> = {
            let inner = self.lock();
            inner
                .entries
                .iter()
                .filter_map(|(key, entry)| {
                    expiry_reason(
                        &entry.last_access,
                        entry.countdown_deadline.as_ref(),
                        now,
                        &self.timings,
                        entry.pinned,
                    )
                    .map(|reason| (key.clone(), reason))
                })
                .collect()
        };
        for (key, reason) in expired {
            self.stop_entry(&key, reason);
        }
    }

    /// 用户关闭预览窗（dismiss）：停止该窗口订阅（无则忽略）。
    pub fn dismiss(&self, key: &str) {
        self.stop_entry(key, "dismissed");
    }

    /// 钉住/取消钉住（悬浮窗固定按钮）：钉住期间跳过空闲超时与回合结束倒计时，
    /// 也不参与 LRU 驱逐。取消钉住时从当前时刻重新计时——否则会按陈旧
    /// `last_access` 立刻被判空闲。状态未变时不重复广播。
    pub fn set_pinned(&self, key: &str, pinned: bool) {
        {
            let mut inner = self.lock();
            let Some(entry) = inner.entries.get_mut(key) else {
                return;
            };
            if entry.pinned == pinned {
                return;
            }
            entry.pinned = pinned;
            if !pinned {
                entry.last_access = Instant::now();
                entry.countdown_deadline = None;
            }
        }
        self.emit(pinned_event(key, pinned));
    }

    /// 关闭全部预览（开关关闭联动，reason 通常为 `disabled`）。
    pub fn stop_all(&self, reason: &'static str) {
        let keys: Vec<String> = {
            let inner = self.lock();
            inner.entries.keys().cloned().collect()
        };
        for key in keys {
            self.stop_entry(&key, reason);
        }
    }

    /// 失败态重试（D8）：按登记的 app_id/window_title 重新定位窗口并重建订阅。
    /// hwnd 可能变化——旧订阅先按 `closed` 终止，重建后以（可能新的）windowKey
    /// 发出 `started`。重新定位失败时仅记日志，失败态卡片保留（可再次重试）。
    pub fn retry(&self, key: &str) {
        let (app_id, window_title) = {
            let inner = self.lock();
            let Some(entry) = inner.entries.get(key) else {
                return;
            };
            (entry.app_id.clone(), entry.window_title.clone())
        };
        self.stop_entry(key, "closed");
        self.notify_access(WindowAccess {
            app_id,
            window_title,
        });
    }

    /// 终止单个订阅并发 `cua_preview_stopped`（无则忽略）。
    fn stop_entry(&self, key: &str, reason: &'static str) {
        let mut inner = self.lock();
        let Some(entry) = inner.entries.remove(key) else {
            return;
        };
        entry.live.store(false, Ordering::Release);
        self.emit(stopped_event(key, reason));
    }

    fn lock(&self) -> MutexGuard<'_, PreviewInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 广播事件（无订阅者时静默丢弃）。
    fn emit(&self, event: Value) {
        let _ = self.events.send(event);
    }
}

/// 生命周期到期判定（D6）：倒计时到期优先于空闲超时；空闲超时无论回合是否
/// 活跃均生效（access 持续刷新即不会到期）。钉住（`pinned`）的订阅不判定到期。
pub(crate) fn expiry_reason(
    last_access: &Instant,
    countdown_deadline: Option<&Instant>,
    now: Instant,
    timings: &PreviewTimings,
    pinned: bool,
) -> Option<&'static str> {
    if pinned {
        return None;
    }
    if let Some(deadline) = countdown_deadline {
        if now >= *deadline {
            return Some("turn_end");
        }
    }
    if now.duration_since(*last_access) >= timings.idle_timeout {
        return Some("idle");
    }
    None
}

/// LRU 驱逐目标：排除 `exclude`（本次要登记的窗口）与钉住的订阅后，最久未
/// 访问的订阅。全部可驱逐对象都被钉住时返回 None（本次不驱逐，登记照常）。
fn lru_victim(
    entries: &HashMap<String, PreviewEntry>,
    exclude: &str,
) -> Option<String> {
    entries
        .iter()
        .filter(|(key, entry)| key.as_str() != exclude && !entry.pinned)
        .min_by_key(|(_, entry)| entry.last_access)
        .map(|(key, _)| key.clone())
}

/// 捕获失败 → 契约失败原因。
pub(crate) fn failure_reason(failure: &FrameFailure) -> &'static str {
    match failure {
        FrameFailure::Closed => "closed",
        FrameFailure::Minimized => "minimized",
        FrameFailure::Capture(_) => "capture_error",
    }
}

/// windowKey 约定：`w{hwnd}`（hwnd 在窗口存续期唯一；销毁后复用的 hwnd 会以
/// owner_changed/closed 终态先关闭旧订阅）。
pub(crate) fn window_key(hwnd: isize) -> String {
    format!("w{hwnd}")
}

/// `cua_preview_started` 事件体。
fn started_event(window: &PreviewWindow, access: &WindowAccess) -> Value {
    json!({
        "type": "cua_preview_started",
        "windowKey": window_key(window.hwnd),
        "title": window.title,
        "pid": window.pid,
        "width": window.width,
        "height": window.height,
        "appId": access.app_id,
        "windowTitle": access.window_title,
    })
}

/// `cua_preview_frame` 事件体（JPEG base64）。
fn frame_event(key: &str, frame: &PreviewFrame, seq: u64) -> Value {
    json!({
        "type": "cua_preview_frame",
        "windowKey": key,
        "seq": seq,
        "jpeg": BASE64.encode(&frame.jpeg),
        "width": frame.width,
        "height": frame.height,
        "originalWidth": frame.original_width,
        "originalHeight": frame.original_height,
        "title": frame.title,
    })
}

/// `cua_preview_failed` 事件体。
fn failed_event(key: &str, reason: &'static str) -> Value {
    json!({
        "type": "cua_preview_failed",
        "windowKey": key,
        "reason": reason,
    })
}

/// `cua_preview_pinned` 事件体（钉住态变更）。
fn pinned_event(key: &str, pinned: bool) -> Value {
    json!({
        "type": "cua_preview_pinned",
        "windowKey": key,
        "pinned": pinned,
    })
}

/// `cua_preview_stopped` 事件体。
fn stopped_event(key: &str, reason: &'static str) -> Value {
    json!({
        "type": "cua_preview_stopped",
        "windowKey": key,
        "reason": reason,
    })
}

/// `cua_preview_evicted` 事件体。
fn evicted_event(key: &str) -> Value {
    json!({
        "type": "cua_preview_evicted",
        "windowKey": key,
        "reason": "lru",
    })
}

#[cfg(test)]
#[path = "cua_preview_tests.rs"]
mod tests;
