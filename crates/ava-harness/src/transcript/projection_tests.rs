//! projection 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::sync::{Arc, Mutex};

// 本文件经 #[path] 挂载为 projection 的兄弟测试模块（projection::tests）：
// `super` 即 projection 模块，transcript 项经 crate 路径引入。
use super::{ProjectionKey, ProjectionObserver, SessionHeader};
use crate::transcript::{Session, TranscriptItem};

/// 观察者捕获到的 item 类型与 uuid（降低回调闭包处的类型复杂度）。
type CapturedItems = Arc<Mutex<Vec<(String, Option<String>)>>>;

/// 裸 item（仅类型，无内容——观察者测试只关心事件到达与类型）。
fn bare_item(item_type: &str) -> TranscriptItem {
    TranscriptItem {
        item_type: item_type.to_string(),
        uuid: None,
        parent_uuid: None,
        message: None,
        result: None,
        subtype: None,
        is_meta: None,
        session_id: None,
        agent_name: None,
        context_usage: None,
        error: None,
        ts_ms: None,
    }
}

/// 隔离的临时会话目录（按测试名 + 进程 id 隔离——测试并行执行，
/// 共享目录会让 remove_dir_all 与其他测试竞态；测试结束清理）。
fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ava_transcript_projection_{name}_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("创建临时目录");
    dir
}

/// ProjectionKey 封闭枚举 serde 往返（snake_case 契约稳定，供未来缓存层落盘）。
#[test]
fn projection_key_serde_roundtrip() {
    for key in [ProjectionKey::ContextUsage, ProjectionKey::TurnStats] {
        let json = serde_json::to_string(&key).expect("序列化");
        let restored: ProjectionKey = serde_json::from_str(&json).expect("反序列化");
        assert_eq!(restored, key);
    }
}

/// SessionHeader::from_session 逐字段提取会话元信息。
#[test]
fn header_from_session_extracts_fields() {
    let dir = temp_dir("header");
    let ws = dir.join("ws");
    let session = Session::start(&dir, &ws).expect("新开会话");
    let header = SessionHeader::from_session(&session);
    assert_eq!(header.session_id, session.session_id);
    assert_eq!(header.created_at_ms, session.created_at_ms);
    assert_eq!(header.workspace_root, ws.to_string_lossy());
    let _ = std::fs::remove_dir_all(&dir);
}

/// append 落盘成功后触发观察者（回调收到 item 的类型与 uuid）。
#[test]
fn append_notifies_observers_after_persist() {
    let dir = temp_dir("notify");
    let store_dir = dir.join("store");
    let ws = dir.join("ws");
    let mut session = Session::start(&store_dir, &ws).expect("新开会话");

    let seen: CapturedItems = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let observer: ProjectionObserver = Arc::new(move |item: &TranscriptItem| {
        sink.lock().expect("观察者计数锁").push((
            item.item_type.clone(),
            item.uuid.clone(),
        ));
    });
    session.add_observer(observer);

    let mut item = bare_item("user");
    item.uuid = Some("u-1".to_string());
    session.append(item).expect("append 成功");

    assert_eq!(
        *seen.lock().expect("观察者计数锁"),
        vec![("user".to_string(), Some("u-1".to_string()))]
    );
    // 通知发生在落盘成功路径上：JSONL 恰有一行。
    let raw = std::fs::read_to_string(&session.path).expect("读取 JSONL");
    assert_eq!(raw.lines().count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// append 落盘失败时不通知观察者（失败路径静默返回 Err，不产生派生视图变更）。
#[test]
fn append_failure_skips_observer_notification() {
    let dir = temp_dir("failure");
    let mut session = Session::start(&dir, &dir).expect("新开会话");
    // 把落盘路径指到一个已存在的目录：open 必然失败。
    session.path = dir.join("blocked_dir");
    std::fs::create_dir_all(&session.path).expect("构造阻塞目录");

    let seen: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let sink = Arc::clone(&seen);
    let observer: ProjectionObserver = Arc::new(move |_item: &TranscriptItem| {
        *sink.lock().expect("观察者计数锁") += 1;
    });
    session.add_observer(observer);

    assert!(session.append(bare_item("user")).is_err());
    assert_eq!(*seen.lock().expect("观察者计数锁"), 0);
    let _ = std::fs::remove_dir_all(&dir);
}
