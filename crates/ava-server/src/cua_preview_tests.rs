//! cua_preview 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 覆盖：事件契约形状、LRU 驱逐、到期判定（空闲/回合结束倒计时及其 D6 语义）、
//! 失败态矩阵与去重、开关联动、dismiss/retry。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::broadcast;

use super::*;
use ava_computer::preview::{FrameFailure, PreviewFrame, PreviewWindow};

/// 短计时参数（驱动状态机）。
fn short_timings() -> PreviewTimings {
    PreviewTimings {
        idle_timeout: Duration::from_millis(80),
        turn_end_linger: Duration::from_millis(120),
    }
}

/// 可翻转开关。
#[derive(Clone)]
struct Gate(Arc<AtomicBool>);

impl Gate {
    fn new(enabled: bool) -> Self {
        Self(Arc::new(AtomicBool::new(enabled)))
    }
    fn set(&self, enabled: bool) {
        self.0.store(enabled, Ordering::Release);
    }
    fn gate(&self) -> EnabledGate {
        let flag = Arc::clone(&self.0);
        Arc::new(move || flag.load(Ordering::Acquire))
    }
}

/// 预置窗口与访问通知。
fn sample_window() -> PreviewWindow {
    PreviewWindow {
        hwnd: 42,
        title: "记事本".to_string(),
        pid: 7,
        width: 800,
        height: 600,
    }
}

fn sample_access() -> WindowAccess {
    WindowAccess {
        app_id: Some("notepad".to_string()),
        window_title: None,
    }
}

/// 预览帧样例。
fn sample_frame(pid: u32) -> PreviewFrame {
    PreviewFrame {
        jpeg: vec![1, 2, 3, 4],
        width: 720,
        height: 405,
        original_width: 1920,
        original_height: 1080,
        title: "记事本".to_string(),
        pid,
    }
}

/// 建管理器并取事件接收端。
fn setup(gate: &Gate) -> (CuaPreviewManager, broadcast::Receiver<Value>) {
    let (tx, rx) = broadcast::channel(64);
    let manager = CuaPreviewManager::with_timings(tx, gate.gate(), short_timings());
    (manager, rx)
}

/// 非阻塞收取全部已排队事件。
fn drain(rx: &mut broadcast::Receiver<Value>) -> Vec<Value> {
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    events
}

/// 收取下一个事件（带超时，防挂死）。
async fn next_event(rx: &mut broadcast::Receiver<Value>) -> Value {
    tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("event within timeout")
        .expect("channel open")
}

#[test]
fn started_event_carries_full_contract() {
    let gate = Gate::new(true);
    let (manager, mut rx) = setup(&gate);
    assert!(manager.register_entry(&sample_window(), &sample_access()));
    let event = drain(&mut rx).pop().expect("started event");
    assert_eq!(event["type"], "cua_preview_started");
    assert_eq!(event["windowKey"], "w42");
    assert_eq!(event["title"], "记事本");
    assert_eq!(event["pid"], 7);
    assert_eq!(event["width"], 800);
    assert_eq!(event["height"], 600);
    assert_eq!(event["appId"], "notepad");
    assert!(event["windowTitle"].is_null());
}

#[test]
fn frame_event_carries_scaled_dims_and_monotonic_seq() {
    let gate = Gate::new(true);
    let (manager, mut rx) = setup(&gate);
    assert!(manager.register_entry(&sample_window(), &sample_access()));
    drain(&mut rx);
    assert!(manager.on_frame("w42", Ok(sample_frame(7))));
    assert!(manager.on_frame("w42", Ok(sample_frame(7))));
    let events = drain(&mut rx);
    assert_eq!(events.len(), 2);
    let first = &events[0];
    assert_eq!(first["type"], "cua_preview_frame");
    assert_eq!(first["windowKey"], "w42");
    assert_eq!(first["seq"], 0);
    assert_eq!(first["width"], 720);
    assert_eq!(first["height"], 405);
    assert_eq!(first["originalWidth"], 1920);
    assert_eq!(first["originalHeight"], 1080);
    assert_eq!(first["jpeg"], BASE64.encode([1u8, 2, 3, 4]));
    assert_eq!(events[1]["seq"], 1);
}

#[test]
fn owner_pid_change_is_terminal() {
    let gate = Gate::new(true);
    let (manager, mut rx) = setup(&gate);
    assert!(manager.register_entry(&sample_window(), &sample_access()));
    drain(&mut rx);
    assert!(!manager.on_frame("w42", Ok(sample_frame(99))));
    let event = drain(&mut rx).pop().expect("stopped event");
    assert_eq!(event["type"], "cua_preview_stopped");
    assert_eq!(event["windowKey"], "w42");
    assert_eq!(event["reason"], "owner_changed");
}

#[test]
fn closed_failure_is_terminal() {
    let gate = Gate::new(true);
    let (manager, mut rx) = setup(&gate);
    assert!(manager.register_entry(&sample_window(), &sample_access()));
    drain(&mut rx);
    assert!(!manager.on_frame("w42", Err(FrameFailure::Closed)));
    let event = drain(&mut rx).pop().expect("stopped event");
    assert_eq!(event["reason"], "closed");
}

#[test]
fn retryable_failures_emit_once_per_transition() {
    let gate = Gate::new(true);
    let (manager, mut rx) = setup(&gate);
    assert!(manager.register_entry(&sample_window(), &sample_access()));
    drain(&mut rx);
    // 连续可恢复失败仅首跃迁上报。
    assert!(manager.on_frame("w42", Err(FrameFailure::Minimized)));
    assert!(manager.on_frame("w42", Err(FrameFailure::Capture("gdi".into()))));
    let failed = drain(&mut rx).pop().expect("failed event");
    assert_eq!(failed["type"], "cua_preview_failed");
    assert_eq!(failed["reason"], "minimized");
    // 恢复后帧续流，失败态清除。
    assert!(manager.on_frame("w42", Ok(sample_frame(7))));
    let events = drain(&mut rx);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["type"], "cua_preview_frame");
}

#[test]
fn tick_closes_idle_entries() {
    let gate = Gate::new(true);
    let (manager, mut rx) = setup(&gate);
    assert!(manager.register_entry(&sample_window(), &sample_access()));
    drain(&mut rx);
    std::thread::sleep(short_timings().idle_timeout + Duration::from_millis(40));
    manager.tick();
    let event = drain(&mut rx).pop().expect("stopped event");
    assert_eq!(event["reason"], "idle");
}

#[test]
fn turn_end_countdown_expires_without_access() {
    let gate = Gate::new(true);
    let (manager, mut rx) = setup(&gate);
    assert!(manager.register_entry(&sample_window(), &sample_access()));
    drain(&mut rx);
    manager.on_turn_end();
    std::thread::sleep(short_timings().turn_end_linger + Duration::from_millis(40));
    manager.tick();
    let event = drain(&mut rx).pop().expect("stopped event");
    assert_eq!(event["reason"], "turn_end");
}

#[test]
fn countdown_continues_across_repeated_turn_ends() {
    // D6：倒计时在下回合开始时继续而非重置——第二次 on_turn_end 不得顺延截止时刻。
    let gate = Gate::new(true);
    let (manager, mut rx) = setup(&gate);
    assert!(manager.register_entry(&sample_window(), &sample_access()));
    drain(&mut rx);
    manager.on_turn_end();
    std::thread::sleep(short_timings().turn_end_linger * 2 / 3);
    manager.on_turn_end();
    std::thread::sleep(short_timings().turn_end_linger * 2 / 3);
    manager.tick();
    let event = drain(&mut rx).pop().expect("stopped event");
    assert_eq!(event["reason"], "turn_end");
}

#[test]
fn access_during_countdown_restores_idle_timing() {
    // D6：倒计时期间再次访问恢复正常空闲计时。
    // 计时余量按 CI 慢 runner 校准（macOS hosted runner sleep 调度抖动可达 100ms+）：
    // no-stop 窗口余量 400ms、stop 窗口余量 100ms，避免 wall-clock 断言 flaky。
    let gate = Gate::new(true);
    let (tx, mut rx) = broadcast::channel(64);
    let manager = CuaPreviewManager::with_timings(
        tx,
        gate.gate(),
        PreviewTimings {
            idle_timeout: Duration::from_millis(600),
            turn_end_linger: Duration::from_millis(100),
        },
    );
    assert!(manager.register_entry(&sample_window(), &sample_access()));
    drain(&mut rx);
    manager.on_turn_end();
    std::thread::sleep(Duration::from_millis(50));
    manager.register_entry(&sample_window(), &sample_access());
    // 原倒计时截止时刻已过：不关闭；刷新后的空闲计时尚未到期。
    std::thread::sleep(Duration::from_millis(150));
    manager.tick();
    assert!(drain(&mut rx).is_empty(), "no stop expected");
    // 空闲超时后关闭。
    std::thread::sleep(Duration::from_millis(500));
    manager.tick();
    let event = drain(&mut rx).pop().expect("stopped event");
    assert_eq!(event["reason"], "idle");
}

#[test]
fn fourth_window_evicts_lru_entry() {
    let gate = Gate::new(true);
    let (manager, mut rx) = setup(&gate);
    let window = |hwnd: isize| PreviewWindow {
        hwnd,
        title: "w".to_string(),
        pid: 1,
        width: 800,
        height: 600,
    };
    assert!(manager.register_entry(&window(1), &sample_access()));
    std::thread::sleep(Duration::from_millis(10));
    assert!(manager.register_entry(&window(2), &sample_access()));
    std::thread::sleep(Duration::from_millis(10));
    assert!(manager.register_entry(&window(3), &sample_access()));
    drain(&mut rx);
    // 4 号入座，最久未访问的 1 号被驱逐。
    assert!(manager.register_entry(&window(4), &sample_access()));
    let events = drain(&mut rx);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["type"], "cua_preview_evicted");
    assert_eq!(events[0]["windowKey"], "w1");
    assert_eq!(events[0]["reason"], "lru");
    assert_eq!(events[1]["type"], "cua_preview_started");
    assert_eq!(events[1]["windowKey"], "w4");
    // 再次访问 2 号后，5 号驱逐 3 号（1 号已不在）。
    std::thread::sleep(Duration::from_millis(10));
    assert!(manager.register_entry(&window(2), &sample_access()));
    std::thread::sleep(Duration::from_millis(10));
    assert!(manager.register_entry(&window(5), &sample_access()));
    let events = drain(&mut rx);
    assert_eq!(events[0]["windowKey"], "w3");
}

#[test]
fn below_min_size_window_is_rejected() {
    let gate = Gate::new(true);
    let (manager, mut rx) = setup(&gate);
    let window = PreviewWindow {
        hwnd: 9,
        title: "tiny".to_string(),
        pid: 1,
        width: 80,
        height: 79,
    };
    assert!(!manager.register_entry(&window, &sample_access()));
    assert!(drain(&mut rx).is_empty());
}

#[test]
fn disabled_gate_blocks_and_tick_stops_all() {
    let gate = Gate::new(false);
    let (manager, mut rx) = setup(&gate);
    assert!(!manager.register_entry(&sample_window(), &sample_access()));
    assert!(drain(&mut rx).is_empty());
    // 开关打开后登记，再关闭并巡检 → 全停。
    gate.set(true);
    assert!(manager.register_entry(&sample_window(), &sample_access()));
    drain(&mut rx);
    gate.set(false);
    manager.tick();
    let event = drain(&mut rx).pop().expect("stopped event");
    assert_eq!(event["reason"], "disabled");
    // 订阅已移除：帧处理返回 false。
    assert!(!manager.on_frame("w42", Ok(sample_frame(7))));
}

#[test]
fn dismiss_stops_entry() {
    let gate = Gate::new(true);
    let (manager, mut rx) = setup(&gate);
    assert!(manager.register_entry(&sample_window(), &sample_access()));
    drain(&mut rx);
    manager.dismiss("w42");
    let event = drain(&mut rx).pop().expect("stopped event");
    assert_eq!(event["reason"], "dismissed");
    manager.dismiss("w42");
    assert!(drain(&mut rx).is_empty(), "dismiss unknown key is no-op");
}

#[tokio::test]
async fn retry_stops_old_subscription_and_re_resolves() {
    let gate = Gate::new(true);
    let (manager, mut rx) = setup(&gate);
    // 登记线索用不可命中的窗口标题（避免真实窗口干扰重试的重新定位）。
    let access = WindowAccess {
        app_id: None,
        window_title: Some("no-such-window-xyz-9".to_string()),
    };
    assert!(manager.register_entry(&sample_window(), &access));
    drain(&mut rx);
    manager.retry("w42");
    let event = next_event(&mut rx).await;
    assert_eq!(event["type"], "cua_preview_stopped");
    assert_eq!(event["reason"], "closed");
    // 重新定位失败 → 不再有事件；订阅表为空。
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(drain(&mut rx).is_empty());
}

#[test]
fn lru_victim_prefers_oldest_and_excludes_incoming() {
    let gate = Gate::new(true);
    let (manager, _rx) = setup(&gate);
    let window = |hwnd: isize| PreviewWindow {
        hwnd,
        title: "w".to_string(),
        pid: 1,
        width: 800,
        height: 600,
    };
    assert!(manager.register_entry(&window(1), &sample_access()));
    std::thread::sleep(Duration::from_millis(10));
    assert!(manager.register_entry(&window(2), &sample_access()));
    let inner = manager.lock();
    assert_eq!(
        lru_victim(&inner.entries, "w2").as_deref(),
        Some("w1"),
        "incoming key excluded"
    );
    assert_eq!(lru_victim(&inner.entries, "w1").as_deref(), Some("w2"));
}

#[test]
fn expiry_reason_matrix() {
    let timings = short_timings();
    let now = Instant::now();
    let fresh = now;
    let stale = now - timings.idle_timeout;
    let expired_deadline = now - Duration::from_millis(1);
    let live_deadline = now + Duration::from_secs(1);
    // 无倒计时：仅空闲判定。
    assert_eq!(
        expiry_reason(&stale, None, now, &timings, /*pinned*/ false),
        Some("idle")
    );
    assert_eq!(
        expiry_reason(&fresh, None, now, &timings, /*pinned*/ false),
        None
    );
    // 倒计时优先于空闲。
    assert_eq!(
        expiry_reason(
            &stale,
            Some(&expired_deadline),
            now,
            &timings,
            /*pinned*/ false
        ),
        Some("turn_end")
    );
    // 倒计时未到期但空闲已超 → idle。
    assert_eq!(
        expiry_reason(
            &stale,
            Some(&live_deadline),
            now,
            &timings,
            /*pinned*/ false
        ),
        Some("idle")
    );
    // 钉住：无论空闲超时还是倒计时到期都不判定过期。
    assert_eq!(
        expiry_reason(
            &stale,
            Some(&expired_deadline),
            now,
            &timings,
            /*pinned*/ true
        ),
        None
    );
}

#[test]
fn pinned_entry_survives_idle_and_turn_end() {
    let gate = Gate::new(true);
    let (manager, mut rx) = setup(&gate);
    assert!(manager.register_entry(&sample_window(), &sample_access()));
    drain(&mut rx);
    manager.set_pinned("w42", true);
    let event = rx.try_recv().expect("pin event");
    assert_eq!(event["type"], "cua_preview_pinned");
    assert_eq!(event["windowKey"], "w42");
    assert_eq!(event["pinned"], true);
    // 钉住后：空闲超时与回合结束倒计时都不再关闭订阅。
    std::thread::sleep(short_timings().idle_timeout + Duration::from_millis(10));
    manager.on_turn_end();
    std::thread::sleep(short_timings().turn_end_linger + Duration::from_millis(10));
    manager.tick();
    assert!(drain(&mut rx).is_empty(), "pinned entry must not expire");
    assert_eq!(manager.lock().entries.len(), 1);
    // 取消钉住：从当前时刻重新计时，不会按陈旧 last_access 立即到期。
    manager.set_pinned("w42", false);
    let unpinned = rx.try_recv().expect("unpin event");
    assert_eq!(unpinned["type"], "cua_preview_pinned");
    assert_eq!(unpinned["pinned"], false);
    manager.tick();
    assert!(drain(&mut rx).is_empty(), "unpin restarts the clock");
    assert_eq!(manager.lock().entries.len(), 1);
}

#[test]
fn pinned_entry_is_not_lru_victim() {
    let gate = Gate::new(true);
    let (manager, _rx) = setup(&gate);
    assert!(manager.register_entry(&sample_window(), &sample_access()));
    manager.set_pinned("w42", true);
    let inner = manager.lock();
    assert_eq!(lru_victim(&inner.entries, "w1"), None, "pinned excluded");
}

#[test]
fn failure_reason_mapping() {
    assert_eq!(failure_reason(&FrameFailure::Closed), "closed");
    assert_eq!(failure_reason(&FrameFailure::Minimized), "minimized");
    assert_eq!(
        failure_reason(&FrameFailure::Capture("x".into())),
        "capture_error"
    );
}
