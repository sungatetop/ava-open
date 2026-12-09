//! `workspace_switch` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use serial_test::serial;
use std::fs;

use super::{build_switch_brief, read_active_workspace, same_workspace, ACTIVE_WORKSPACE_FILE};

/// 独立临时数据目录（测试结束由调用方清理）。
fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_ws_switch_{}_{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

// —— read_active_workspace ——

#[test]
#[serial]
fn read_active_workspace_returns_persisted_path() {
    let dir = temp_dir("read_ok");
    let path = r"C:\workspace\MyProject";
    fs::write(
        dir.join(ACTIVE_WORKSPACE_FILE),
        serde_json::to_string(&Some(path)).expect("序列化"),
    )
    .expect("写激活工作空间");
    assert_eq!(read_active_workspace(&dir), Some(path.to_string()));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn read_active_workspace_missing_file_is_none() {
    let dir = temp_dir("read_missing");
    assert_eq!(read_active_workspace(&dir), None);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn read_active_workspace_null_blank_or_corrupt_is_none() {
    let dir = temp_dir("read_bad");
    let file = dir.join(ACTIVE_WORKSPACE_FILE);

    fs::write(&file, "null").expect("写 null");
    assert_eq!(read_active_workspace(&dir), None, "null 视同未选择");

    fs::write(&file, serde_json::to_string(&Some("   ")).expect("序列化")).expect("写空白");
    assert_eq!(read_active_workspace(&dir), None, "空白串视同未选择");

    fs::write(&file, "{not json").expect("写损坏内容");
    assert_eq!(
        read_active_workspace(&dir),
        None,
        "损坏 JSON 不panic，返回 None"
    );

    let _ = fs::remove_dir_all(&dir);
}

// —— same_workspace ——

#[test]
#[serial]
fn same_workspace_tolerates_slash_and_case_differences() {
    assert!(same_workspace(
        r"C:\workspace\MyProject",
        "C:/workspace/MyProject"
    ));
    assert!(same_workspace(
        r"C:\workspace\MyProject",
        r"C:\workspace\MyProject\"
    ));
    assert!(same_workspace(
        r"\\?\C:\workspace\MyProject",
        r"C:\workspace\MyProject"
    ));
    assert!(!same_workspace(
        r"C:\workspace\MyProject",
        r"C:\workspace\other"
    ));
}

// —— build_switch_brief ——

#[test]
#[serial]
fn switch_brief_carries_space_overview_and_proactive_instruction() {
    let running = vec![
        ("修复登录 bug".to_string(), "运行中".to_string()),
        ("补全单测".to_string(), "排队".to_string()),
    ];
    let recent = vec![("重构 API 层".to_string(), "已拆分为六个模块".to_string())];
    let brief = build_switch_brief(
        Some("MyProject"),
        r"C:\workspace\MyProject",
        Some(12),
        &running,
        &recent,
    );

    assert!(brief.starts_with("[工作空间切换]"), "须有统一前缀: {brief}");
    assert!(brief.contains("MyProject"), "须含工作空间名");
    assert!(brief.contains(r"C:\workspace\MyProject"), "须含工作空间路径");
    assert!(brief.contains("12 个会话"), "须含会话数: {brief}");
    assert!(brief.contains("进行中的子任务 2 个"), "须含进行中数量");
    assert!(
        brief.contains("修复登录 bug（运行中）"),
        "须含进行中条目与状态"
    );
    assert!(brief.contains("最近完成 1 条"), "须含最近完成数量");
    assert!(
        brief.contains("重构 API 层：已拆分为六个模块"),
        "须含最近完成摘要"
    );
    assert!(brief.contains("send_message_to_user"), "须指明汇报工具");
    assert!(brief.contains("主动汇报"), "须要求主动汇报");
    assert!(brief.contains("问用户想了解什么"), "须主动询问用户意图");
    assert!(brief.contains("不要沉默"), "禁止沉默");
    assert!(brief.contains("「已切换」"), "禁止只回一句已切换");
}

#[test]
#[serial]
fn switch_brief_declares_empty_ledger_and_unregistered_workspace() {
    let brief = build_switch_brief(None, r"C:\tmp\scratch", None, &[], &[]);
    assert!(brief.contains("尚未在注册表中登记"), "{brief}");
    assert!(brief.contains("会话数未知"), "{brief}");
    assert!(brief.contains("进行中的子任务：无"), "{brief}");
    assert!(brief.contains("最近完成：无结算记录"), "{brief}");
}

#[test]
#[serial]
fn switch_brief_truncates_long_digest() {
    let long = "细".repeat(120);
    let recent = vec![("长任务".to_string(), long)];
    let brief = build_switch_brief(Some("demo"), r"C:\demo", Some(1), &[], &recent);
    assert!(brief.contains('…'), "超长摘要须截断并补省略号: {brief}");
    assert!(!brief.contains(&"细".repeat(120)), "不得原样保留超长摘要");
}
