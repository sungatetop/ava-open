//! `sse` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn parses_single_event() {
    let mut parser = SseParser::new();
    let events = parser
        .push(b"event: message_stop\ndata: {}\n\n")
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event, "message_stop");
    assert_eq!(events[0].data, "{}");
}

#[test]
fn accumulates_across_chunks() {
    let mut parser = SseParser::new();
    // 第一段已含一个完整事件（\n\n），应解析出 1 个
    let first = parser.push(b"data: {\"a\":1}\n\ndata: {\"b\":2}").unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].data, "{\"a\":1}");
    // 第二段补齐第二个事件
    let second = parser.push(b"\n\n").unwrap();
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].data, "{\"b\":2}");
}

#[test]
fn finish_flushes_remaining() {
    let mut parser = SseParser::new();
    parser.push(b"data: x\n\n").unwrap();
    let events = parser.finish().unwrap();
    assert!(events.is_empty());
}
