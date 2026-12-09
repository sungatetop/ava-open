//! `spill_policy` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use crate::jobs::SessionId;
use crate::retention::TextStrategy;
use crate::spill::{SaveTextSpill, SpillOwner, SpillService, SpillSource};
use crate::spill_policy::{budget_of, retain_with_spill};

fn tmp_root(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ava_spill_policy_{}_{tag}", std::process::id()))
}

fn service(root: &PathBuf) -> Arc<SpillService> {
    Arc::new(SpillService::new(root))
}

fn req(content: String) -> SaveTextSpill {
    SaveTextSpill {
        owner: SpillOwner { session_id: SessionId::new("s1") },
        source: SpillSource::Tool {
            tool_name: "Bash".into(),
            call_id: "call-1".into(),
            label: "output".into(),
        },
        suggested_name: "bash-output.txt".into(),
        content,
    }
}

fn cleanup(root: &PathBuf) {
    let _ = fs::remove_file(root);
    let _ = fs::remove_dir_all(root);
}

/// 预算内原样返回：不触发落盘（root 目录不应被创建）、无省略。
#[test]
fn within_budget_returns_as_is_without_spill() {
    let root = tmp_root("within");
    cleanup(&root);
    let svc = service(&root);
    let request = req("short".into());

    let bounded =
        retain_with_spill("short", TextStrategy::Tail { max_bytes: 8 }, Some((&svc, &request)));

    assert_eq!(bounded, crate::spill_policy::BoundedText {
        text: "short".into(),
        truncated: false,
        omitted_bytes: 0,
    });
    assert!(!root.exists(), "within-budget call must not touch the spill root");

    cleanup(&root);
}

/// 超限 + spill 成功：预览保留尾部 + 省略子句 + 定位与恢复指引；完整原文落盘。
#[test]
fn over_budget_with_spill_appends_notice_and_writes_file() {
    let root = tmp_root("spilled");
    cleanup(&root);
    let svc = service(&root);
    let request = req("0123456789".into());

    let bounded =
        retain_with_spill(&request.content, TextStrategy::Tail { max_bytes: 8 }, Some((&svc, &request)));

    assert!(bounded.truncated);
    assert_eq!(bounded.omitted_bytes, 2);
    let expected_path = root.join("s1").join("bash-output.txt");
    let expected_notice = format!(
        "(Omitted 2 bytes. Full formatted result stored at: {}. The full content is on disk; \
         read it back with the file read tool to recover the omitted part.)",
        expected_path.display()
    );
    assert_eq!(bounded.text, format!("23456789\n{expected_notice}"));
    assert_eq!(fs::read_to_string(&expected_path).unwrap(), "0123456789");

    cleanup(&root);
}

/// 超限 + spill 落盘失败（root 是普通文件）：降级原样回填，模型拿到全部内容。
#[test]
fn over_budget_spill_failure_falls_back_to_full_text() {
    let root = tmp_root("failure");
    cleanup(&root);
    fs::write(&root, "not a directory").unwrap();
    let svc = service(&root);
    let request = req("0123456789".into());

    let bounded =
        retain_with_spill(&request.content, TextStrategy::Tail { max_bytes: 8 }, Some((&svc, &request)));

    assert_eq!(bounded.text, "0123456789");
    assert!(!bounded.truncated, "model received the full text: nothing omitted");
    assert_eq!(bounded.omitted_bytes, 0);

    cleanup(&root);
}

/// 超限 + 未配置 spill：纯有界化（旧行为）——保留尾部，无恢复路径。
#[test]
fn over_budget_without_spill_keeps_bounded_text() {
    let bounded = retain_with_spill("0123456789", TextStrategy::Tail { max_bytes: 8 }, None);

    assert_eq!(bounded.text, "23456789");
    assert!(bounded.truncated);
    assert_eq!(bounded.omitted_bytes, 2);
}

/// head 策略同样适用：保留前缀，省略后缀，通知与落盘一致。
#[test]
fn head_strategy_spills_the_suffix() {
    let root = tmp_root("head");
    cleanup(&root);
    let svc = service(&root);
    let request = req("0123456789".into());

    let bounded =
        retain_with_spill(&request.content, TextStrategy::Head { max_bytes: 8 }, Some((&svc, &request)));

    assert!(bounded.text.starts_with("01234567\n(Omitted 2 bytes."));
    assert_eq!(fs::read_to_string(root.join("s1").join("bash-output.txt")).unwrap(), "0123456789");

    cleanup(&root);
}

/// 多字节切口安全：尾部窗口切入 UTF-8 码点时修剪前导延续字节，
/// 返回文本绝不携带替换字符。
#[test]
fn tail_cut_trims_partial_utf8_instead_of_replacement_chars() {
    let root = tmp_root("utf8");
    cleanup(&root);
    let svc = service(&root);
    // "你好世界" = 12 字节（每字符 3 字节）；Tail{7} 的原始切口落在「好」的
    // 延续字节上，应修剪为「世界」。
    let request = req("你好世界".into());

    let bounded =
        retain_with_spill(&request.content, TextStrategy::Tail { max_bytes: 7 }, Some((&svc, &request)));

    assert!(bounded.text.starts_with("世界"));
    assert!(!bounded.text.contains('\u{FFFD}'));
    assert_eq!(bounded.omitted_bytes, 6);

    cleanup(&root);
}

/// 策略预算 = 各窗口之和。
#[test]
fn budget_of_sums_windows() {
    assert_eq!(budget_of(TextStrategy::Head { max_bytes: 5 }), 5);
    assert_eq!(budget_of(TextStrategy::Tail { max_bytes: 5 }), 5);
    assert_eq!(budget_of(TextStrategy::HeadTail { head_bytes: 2, tail_bytes: 3 }), 5);
}
