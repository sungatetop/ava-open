//! `retention` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

// ---------- ItemRetainer ----------

#[test]
fn item_retainer_keeps_head_and_counts_exact_omissions() {
    let mut r = ItemRetainer::head(3);
    for i in 0..5 {
        r.push(i);
    }
    let out = r.finish();
    assert_eq!(
        out,
        RetainedItems {
            items: vec![0, 1, 2],
            truncated: true,
            seen: 5,
            kept: 3,
            omitted: Omitted::Exact(2),
        }
    );
}

#[test]
fn item_retainer_within_budget_reports_none() {
    let mut r = ItemRetainer::head(3);
    let first = r.push("a");
    let second = r.push("b");
    assert_eq!(first, PushDecision { kept: true, truncated: false });
    assert_eq!(second, PushDecision { kept: true, truncated: false });
    let out = r.finish();
    assert_eq!(out.items, vec!["a", "b"]);
    assert_eq!(out.omitted, Omitted::None);
    assert!(!out.truncated);
}

#[test]
fn item_retainer_zero_cap_omits_all() {
    let mut r = ItemRetainer::head(0);
    for i in 0..3 {
        let decision = r.push(i);
        assert_eq!(decision, PushDecision { kept: false, truncated: true });
    }
    let out = r.finish();
    assert_eq!(out.items, Vec::<i32>::new());
    assert_eq!(out.kept, 0);
    assert_eq!(out.seen, 3);
    assert_eq!(out.omitted, Omitted::Exact(3));
}

// ---------- TextRetainer: head ----------

#[test]
fn text_head_keeps_prefix_and_counts_omitted() {
    let mut r = TextRetainer::new(TextStrategy::Head { max_bytes: 4 });
    r.push_str("abcdefghij");
    let out = r.finish();
    assert_eq!(out.text, "abcd");
    assert_eq!(out.omitted_bytes, Omitted::Exact(6));
    assert!(out.truncated);
}

#[test]
fn text_head_trims_partial_utf8_at_cut() {
    // "abc你def" = 3 + 3 + 3 字节；head 4 字节切在「你」中间。
    let mut r = TextRetainer::new(TextStrategy::Head { max_bytes: 4 });
    r.push_str("abc你def");
    let out = r.finish();
    // 不完整码点被整体修剪：无替换字符，省略数计入修剪的字节（6 = 9 - 3）。
    assert_eq!(out.text, "abc");
    assert!(!out.text.contains('\u{fffd}'));
    assert_eq!(out.omitted_bytes, Omitted::Exact(6));
}

#[test]
fn text_head_within_budget_reports_none() {
    let mut r = TextRetainer::new(TextStrategy::Head { max_bytes: 100 });
    let decision = r.push_str("hello");
    assert_eq!(decision, PushDecision { kept: true, truncated: false });
    let out = r.finish();
    assert_eq!(out.text, "hello");
    assert_eq!(out.omitted_bytes, Omitted::None);
}

// ---------- TextRetainer: tail ----------

#[test]
fn text_tail_trims_leading_continuation() {
    // tail 4 字节切在「你」后随字节内。
    let mut r = TextRetainer::new(TextStrategy::Tail { max_bytes: 4 });
    r.push_str("abc你def");
    let out = r.finish();
    assert_eq!(out.text, "def");
    assert!(!out.text.contains('\u{fffd}'));
    assert_eq!(out.omitted_bytes, Omitted::Exact(6));
}

#[test]
fn text_suffix_slides_over_many_chunks() {
    let mut r = TextRetainer::new(TextStrategy::Tail { max_bytes: 7 });
    assert_eq!(r.push_str("aaa"), PushDecision { kept: true, truncated: false });
    assert_eq!(r.push_str("bbb"), PushDecision { kept: true, truncated: false });
    assert_eq!(r.push_str("ccc"), PushDecision { kept: false, truncated: true });
    let _ = r.push_str("ddd");
    let out = r.finish();
    assert_eq!(out.text, "bcccddd");
    // 12 字节总流，保留末 7 字节。
    assert_eq!(out.omitted_bytes, Omitted::Exact(5));
}

#[test]
fn text_single_chunk_larger_than_suffix_window() {
    let mut r = TextRetainer::new(TextStrategy::Tail { max_bytes: 10 });
    let decision = r.push_str(&"a".repeat(100));
    assert_eq!(decision, PushDecision { kept: false, truncated: true });
    let out = r.finish();
    assert_eq!(out.text, "a".repeat(10));
    assert_eq!(out.omitted_bytes, Omitted::Exact(90));
}

// ---------- TextRetainer: headTail ----------

#[test]
fn text_head_tail_omits_middle() {
    let mut r = TextRetainer::new(TextStrategy::HeadTail { head_bytes: 4, tail_bytes: 4 });
    r.push_str("abcdefghij");
    let out = r.finish();
    assert_eq!(out.text, "abcdghij");
    assert_eq!(out.omitted_bytes, Omitted::Exact(2));
}

#[test]
fn text_no_omission_spans_boundary_contiguously() {
    // "ab你cd" = 7 字节；head 3 + tail 4 = 7 = total：无省略，head|tail 切分
    // 落在「你」中间。相邻整体必须一次解码，跨界码点不得被破坏。
    let mut r = TextRetainer::new(TextStrategy::HeadTail { head_bytes: 3, tail_bytes: 4 });
    r.push_str("ab你cd");
    let out = r.finish();
    assert_eq!(out.text, "ab你cd");
    assert!(!out.text.contains('\u{fffd}'));
    assert_eq!(out.omitted_bytes, Omitted::None);
}

#[test]
fn text_head_tail_with_real_gap_trims_both_cuts() {
    // 9 字节流，head 4 + tail 4：中间省略 1 字节，两个切口各落在「你」内。
    let mut r = TextRetainer::new(TextStrategy::HeadTail { head_bytes: 4, tail_bytes: 4 });
    r.push_str("abc你def");
    let out = r.finish();
    assert_eq!(out.text, "abcdef");
    assert!(!out.text.contains('\u{fffd}'));
    // 预算省略 1 字节 + 两侧边界修剪各 1 字节 = 3。
    assert_eq!(out.omitted_bytes, Omitted::Exact(3));
}

#[test]
fn text_push_and_finish_agree_on_truncation() {
    let mut r = TextRetainer::new(TextStrategy::Head { max_bytes: 5 });
    let mut push_truncated = false;
    for chunk in ["aa", "bb", "cc", "dd"] {
        let decision = r.push_str(chunk);
        push_truncated |= decision.truncated;
    }
    let out = r.finish();
    assert_eq!(push_truncated, out.truncated);
    // 流 "aabbccdd" 共 8 字节，head 5 → "aabbc"。
    assert_eq!(out.text, "aabbc");
    assert_eq!(out.omitted_bytes, Omitted::Exact(3));
}

// ---------- describe_omitted / format_retention_notice ----------

#[test]
fn describe_omitted_variants() {
    assert_eq!(describe_omitted(Omitted::None, RetentionUnit::Items), "");
    assert_eq!(describe_omitted(Omitted::Exact(3), RetentionUnit::Items), "Omitted 3 items.");
    assert_eq!(describe_omitted(Omitted::Exact(120), RetentionUnit::Bytes), "Omitted 120 bytes.");
    assert_eq!(describe_omitted(Omitted::Unknown, RetentionUnit::Lines), "More lines were omitted.");
}

#[test]
fn format_retention_notice_joins_clause_and_recovery() {
    let notice = RetentionNotice {
        scope: "grep".into(),
        strategy: RetainStrategy::Head,
        unit: RetentionUnit::Items,
        limit: RetentionLimit::Single(100),
        kept: 100,
        omitted: Omitted::Exact(3),
    };
    let footer = format_retention_notice(&notice, |_| "Narrow the pattern to see more.".into());
    assert_eq!(footer, "Omitted 3 items. Narrow the pattern to see more.");
}

#[test]
fn format_retention_notice_empty_halves() {
    let none_notice = RetentionNotice {
        scope: "web_fetch".into(),
        strategy: RetainStrategy::Head,
        unit: RetentionUnit::Bytes,
        limit: RetentionLimit::Single(1024),
        kept: 100,
        omitted: Omitted::None,
    };
    // 省略子句为空：只剩恢复指引，无前导空格。
    assert_eq!(format_retention_notice(&none_notice, |_| "Recover here.".into()), "Recover here.");

    let exact_notice = RetentionNotice {
        scope: "bash stdout".into(),
        strategy: RetainStrategy::Tail,
        unit: RetentionUnit::Bytes,
        limit: RetentionLimit::Single(2048),
        kept: 2048,
        omitted: Omitted::Exact(12),
    };
    // 恢复指引为空：只剩省略子句。
    assert_eq!(format_retention_notice(&exact_notice, |_| String::new()), "Omitted 12 bytes.");
}
