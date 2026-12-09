//! events 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 覆盖纯函数：结算简报组装（outcome 文案 / 摘要 / 错误拼接）与 transcript
//! 尾读摘要（临时目录隔离，手工构造 JSONL 行）。

use super::{
    build_briefing, build_retrospective, elapsed_minutes, last_assistant_digest, read_report,
    truncate_chars, DIGEST_MAX_CHARS,
};
use serial_test::serial;

/// 测试用公共分区（匿名根，`root == data_dir`）。
fn part(root: &std::path::Path) -> ava_harness::transcript::UserPartition {
    ava_harness::transcript::UserPartition::public(root)
}

#[test]
#[serial]
fn briefing_completed_with_digest_and_errors() {
    let brief = build_briefing(
        "s1",
        "修登录 bug",
        Some("登录修复"),
        "completed",
        5,
        &Some(vec!["provider 500".to_string()]),
        Some("已修复并验证".to_string()),
    );
    assert!(brief.contains("[worker 结算] 会话 s1（修登录 bug）已完成，共 5 轮。"));
    assert!(
        brief.contains("（立项：登录修复）"),
        "立项归属须随结算回灌: {brief}"
    );
    assert!(brief.contains("最后输出摘要：已修复并验证"));
    assert!(brief.contains("错误：provider 500"));
    assert!(brief.contains("send_message_to_user"));
}

#[test]
#[serial]
fn briefing_single_task_has_no_initiative_marker() {
    let brief = build_briefing("s3", "t", None, "completed", 1, &None, None);
    assert!(!brief.contains("立项"), "单次任务不带立项标记: {brief}");
}

#[test]
#[serial]
fn briefing_maps_outcome_and_keeps_unknown_verbatim() {
    let brief = build_briefing("s2", "t", None, "model_error", 1, &None, None);
    assert!(brief.contains("模型错误"));
    let brief = build_briefing("s2", "t", None, "weird_outcome", 1, &None, None);
    assert!(brief.contains("weird_outcome"));
}

#[test]
#[serial]
fn retrospective_carries_reason_memory_guide_and_no_auto_redispatch() {
    // 失败原因优先取台账 fail_reason。
    let retro = build_retrospective("s1", "修登录 bug", Some("provider 500 连续超时"), &None);
    assert!(retro.contains("[复盘请求] worker s1（修登录 bug）已连续失败 2 次"));
    assert!(retro.contains("provider 500 连续超时"));
    assert!(retro.contains("SaveMemory"), "必须含沉淀指引: {retro}");
    assert!(retro.contains("scope=\"project\""));
    assert!(retro.contains("[butler]"));
    assert!(retro.contains("不要自动重派"), "必须含重派约束: {retro}");

    // fail_reason 缺省回退 RunEnd 首条错误。
    let retro = build_retrospective("s2", "t", None, &Some(vec!["模型连续报错".to_string()]));
    assert!(retro.contains("模型连续报错"));

    // 双缺省给显式占位（不产出空原因句）。
    let retro = build_retrospective("s3", "t", None, &None);
    assert!(retro.contains("（无失败原因记录）"));
}

#[test]
#[serial]
fn truncate_chars_is_char_safe() {
    assert_eq!(truncate_chars("hello", 10), "hello");
    let cut = truncate_chars("你好世界", 2);
    assert_eq!(cut, "你好…");
    assert_eq!(
        truncate_chars(&"字".repeat(DIGEST_MAX_CHARS + 10), DIGEST_MAX_CHARS)
            .chars()
            .count(),
        DIGEST_MAX_CHARS + 1
    );
}

#[test]
#[serial]
fn last_assistant_digest_reads_last_assistant_text() {
    let dir = std::env::temp_dir().join(format!("ava_butler_events_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let project = dir.join("projects").join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let sid = "sess_digest";
    std::fs::write(
        project.join(format!("{sid}.jsonl")),
        concat!(
            r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"干活"}]}}"#,
            "\n",
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"..."},{"type":"text","text":"  干完了  "}]}}"#,
            "\n",
            r#"{"type":"result","result":"done"}"#,
            "\n",
        ),
    )
    .unwrap();

    let digest = last_assistant_digest(&part(&dir), sid, 100).unwrap();
    assert_eq!(digest, "干完了");
    assert!(last_assistant_digest(&part(&dir), "sess_missing", 100).is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn read_report_returns_digest_and_tool_use_count_in_one_pass() {
    let dir = std::env::temp_dir().join(format!("ava_butler_report_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let project = dir.join("projects").join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let sid = "sess_report";
    std::fs::write(
        project.join(format!("{sid}.jsonl")),
        concat!(
            r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"干活"}]}}"#,
            "\n",
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"ReadFile","input":{}},{"type":"tool_use","id":"t2","name":"Grep","input":{}}]}}"#,
            "\n",
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"t3","name":"Edit","input":{}},{"type":"text","text":"改完了"}]}}"#,
            "\n",
        ),
    )
    .unwrap();

    let (digest, tool_calls) = read_report(&part(&dir), sid, 100);
    assert_eq!(digest.as_deref(), Some("改完了"));
    assert_eq!(tool_calls, 3, "应统计全部 tool_use 块");
    // 缺失会话：摘要与计数均降级为空 / 0，不报错。
    assert_eq!(read_report(&part(&dir), "sess_missing", 100), (None, 0));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn elapsed_minutes_parses_epoch_millis_and_degrades_to_zero() {
    let now: u64 = crate::utils::now_str().parse().unwrap();
    assert_eq!(elapsed_minutes(&(now - 125_000).to_string()), 2);
    assert_eq!(elapsed_minutes(&now.to_string()), 0, "刚派发按 0 分钟");
    assert_eq!(elapsed_minutes("not-a-number"), 0, "非法时间戳按 0 计");
    // 未来时间戳（时钟回拨）不得下溢。
    assert_eq!(elapsed_minutes(&(now + 600_000).to_string()), 0);
}
