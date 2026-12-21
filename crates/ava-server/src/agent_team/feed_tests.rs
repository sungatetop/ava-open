//! `feed` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use super::{
    deliverables_line, member_turn_line, team_finished_line, team_started_line, truncate_chars,
    ButlerFeed,
};

/// sink 未注入时 emit 静默丢弃（不 panic、不投递）。
#[test]
fn emit_without_sink_is_silent() {
    let feed = ButlerFeed::default();
    feed.emit(member_turn_line("团队", "小张", 1, "completed", None));
}

/// 注入后 emit 到达 sink；后注覆盖前注（座位切换语义）。
#[test]
fn emit_reaches_sink_and_set_overwrites() {
    let feed = ButlerFeed::default();
    let first = Arc::new(AtomicUsize::new(0));
    feed.set_sink(Arc::new({
        let first = Arc::clone(&first);
        move |_| {
            first.fetch_add(1, Ordering::SeqCst);
        }
    }));
    feed.emit("a".to_string());
    feed.emit("b".to_string());
    assert_eq!(first.load(Ordering::SeqCst), 2);

    let second = Arc::new(AtomicUsize::new(0));
    feed.set_sink(Arc::new({
        let second = Arc::clone(&second);
        move |_| {
            second.fetch_add(1, Ordering::SeqCst);
        }
    }));
    feed.emit("c".to_string());
    assert_eq!(first.load(Ordering::SeqCst), 2, "旧 sink 不再被调用");
    assert_eq!(second.load(Ordering::SeqCst), 1);
}

/// 按字符截断：中文不截半，未超限原样返回。
#[test]
fn truncate_chars_limits_by_char_count() {
    assert_eq!(truncate_chars("你好世界", 10), "你好世界");
    let cut = truncate_chars("你好世界", 3);
    assert_eq!(cut, "你好…");
    assert_eq!(cut.chars().count(), 3, "总长不超过 max（含省略号）");
}

/// 成员回合终态行：completed 附产出行，digest 空白不附。
#[test]
fn member_turn_line_includes_outcome_and_digest() {
    let line = member_turn_line("修复队", "小张", 2, "completed", Some("已定位登录回归并修复"));
    assert!(line.starts_with("[团队摘要] 「修复队」小张 第 2 轮完成。"), "{line}");
    assert!(line.contains("\n产出：已定位登录回归并修复"), "{line}");

    let line = member_turn_line("修复队", "小张", 2, "completed", Some("   "));
    assert!(!line.contains("产出"), "{line}");
}

/// 成员回合终态行：非 completed 的 outcome 文案映射。
#[test]
fn member_turn_line_maps_outcome_text() {
    assert!(member_turn_line("t", "m", 1, "model_error", None).contains("第 1 轮出错。"));
    assert!(member_turn_line("t", "m", 1, "interrupted", None).contains("第 1 轮被中断。"));
    assert!(member_turn_line("t", "m", 1, "custom", None).contains("第 1 轮custom。"));
}

/// 交付宣告行：含数量与交付物清单。
#[test]
fn deliverables_line_lists_files() {
    let files = vec!["out/report.md".to_string(), "out/fix.patch".to_string()];
    let line = deliverables_line("修复队", "老李", 3, &files);
    assert!(line.starts_with("[团队摘要] 「修复队」老李 第 3 轮交付 2 个文件。"), "{line}");
    assert!(line.contains("交付物：out/report.md、out/fix.patch"), "{line}");
}

/// 启停行：含团队名、id 与成员数。
#[test]
fn team_start_and_finish_lines() {
    let start = team_started_line("修复队", "team-1", 3);
    assert!(start.contains("「修复队」（team-1）已启动，共 3 名成员。"), "{start}");
    let finish = team_finished_line("修复队", "team-1");
    assert!(finish.contains("「修复队」（team-1）运行已结束。"), "{finish}");
}
