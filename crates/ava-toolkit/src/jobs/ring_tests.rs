//! ring 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::{Channel, OutputRing};

#[test]
fn append_and_consumed_read_is_incremental_without_duplicates() {
    let mut ring = OutputRing::new(1024);
    ring.append(Channel::Stdout, "hello ");
    ring.append(Channel::Stdout, "world");

    let first = ring.read();
    assert_eq!(first.chunks.len(), 2);
    assert_eq!(
        first.chunks.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
        vec!["hello ", "world"]
    );
    assert_eq!(first.next, 11);
    assert!(!first.lossy);

    // 已消费，第二次读为空且游标不回退。
    let second = ring.read();
    assert!(second.chunks.is_empty());
    assert_eq!(second.next, 11);
}

#[test]
fn read_excludes_log_but_read_at_includes_it() {
    let mut ring = OutputRing::new(1024);
    ring.append(Channel::Stdout, "out");
    ring.append(Channel::Log, "narration");
    ring.append(Channel::Stderr, "err");

    let consumed = ring.read();
    assert_eq!(
        consumed.chunks.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
        vec!["out", "err"]
    );

    let observed = ring.read_at(0);
    assert_eq!(
        observed.chunks.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
        vec!["out", "narration", "err"]
    );
    // 观察读不推进消费游标（此处游标已到末尾，验证的是 read_at 后再读为空）。
    assert!(ring.read().chunks.is_empty());
}

#[test]
fn retention_drops_oldest_and_marks_lossy() {
    let mut ring = OutputRing::new(8);
    ring.append(Channel::Stdout, "aaaaaaaa"); // 8B 全保留
    ring.append(Channel::Stdout, "bbbb");     // 触发裁剪：丢最早的 4B
    assert_eq!(ring.earliest(), 4);

    // 从 0 读：跨越丢弃点 → lossy，且只返回保留部分（chunk 按块返回，不合并）。
    let observed = ring.read_at(0);
    assert!(observed.lossy);
    assert_eq!(
        observed.chunks.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
        vec!["aaaa", "bbbb"]
    );

    // 消费读自当前游标（=8，恰在保留区间内）只读新块，无 lossy。
    let mut ring2 = OutputRing::new(8);
    ring2.append(Channel::Stdout, "aaaaaaaa");
    ring2.read();
    ring2.append(Channel::Stdout, "bbbb");
    let consumed = ring2.read();
    assert!(!consumed.lossy);
    assert_eq!(consumed.chunks.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), vec!["bbbb"]);
}

#[test]
fn retention_partial_trim_is_utf8_safe() {
    // "你好" = 6B；cap=4 时整块落地后裁剪到尾 4B（"好"），不得切出半个字符。
    let mut ring = OutputRing::new(4);
    ring.append(Channel::Stdout, "你好");
    assert_eq!(ring.earliest(), 2);
    let read = ring.read_at(0);
    assert_eq!(
        read.chunks.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
        vec!["好"]
    );
}

#[test]
fn append_oversized_keeps_tail_within_cap() {
    let mut ring = OutputRing::new(4);
    ring.append(Channel::Stdout, "abcdefgh");
    assert_eq!(ring.earliest(), 4);
    assert_eq!(ring.total(), 8);
    let read = ring.read();
    assert_eq!(read.chunks.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), vec!["efgh"]);
}

#[test]
fn export_concatenates_channels_in_order_and_excludes_log() {
    let mut ring = OutputRing::new(1024);
    ring.append(Channel::Stdout, "one;");
    ring.append(Channel::Log, "aside");
    ring.append(Channel::Stderr, "two;");
    ring.append(Channel::Stdout, "three;");
    assert_eq!(ring.export(), "one;two;three;");
}

#[test]
fn empty_append_is_ignored_and_settle_trim_tightens() {
    let mut ring = OutputRing::new(64);
    ring.append(Channel::Stdout, "");
    assert_eq!(ring.total(), 0);

    ring.append(Channel::Stdout, "abcdefgh");
    ring.settle_trim(4);
    assert_eq!(ring.earliest(), 4);
    assert_eq!(ring.read_at(0).chunks.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), vec!["efgh"]);
}
