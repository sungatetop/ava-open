//! `file_watch` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::{build_briefing, WatchConfig};
use serial_test::serial;

#[test]
#[serial]
fn briefing_dedups_and_lists_paths() {
    let paths = vec![
        "C:/ws/src/a.rs".to_string(),
        "C:/ws/src/b.rs".to_string(),
        "C:/ws/src/a.rs".to_string(),
    ];
    let brief = build_briefing(&paths);
    assert!(brief.starts_with("[文件变更] 监听路径发生 2 处变更"));
    assert!(brief.contains("a.rs"));
    assert!(brief.contains("b.rs"));
    assert!(brief.contains("send_message_to_session"));
}

#[test]
#[serial]
fn briefing_summarizes_overflow() {
    let paths: Vec<String> = (0..12).map(|i| format!("C:/ws/f{i}.txt")).collect();
    let brief = build_briefing(&paths);
    assert!(brief.contains("12 处变更"));
    assert!(brief.contains("f0.txt"));
    assert!(brief.contains("另有 4 处略"));
    assert!(!brief.contains("f11.txt"), "超上限路径不应逐条列出");
}

#[test]
#[serial]
fn watch_config_defaults_when_missing_or_invalid() {
    let dir = std::env::temp_dir().join(format!("ava_butler_filewatch_{}", std::process::id()));
    std::fs::create_dir_all(&dir).ok();
    // 缺失 → 缺省（disabled）。
    let config = WatchConfig::load(&dir);
    assert!(!config.enabled);
    assert!(config.paths.is_empty());
    // 解析失败 → 缺省（disabled）。
    std::fs::create_dir_all(dir.join("butler")).ok();
    std::fs::write(dir.join("butler").join("watch.json"), "not-json{").ok();
    let config = WatchConfig::load(&dir);
    assert!(!config.enabled);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[serial]
fn watch_config_roundtrip() {
    let dir = std::env::temp_dir().join(format!("ava_butler_filewatch_rt_{}", std::process::id()));
    std::fs::create_dir_all(dir.join("butler")).ok();
    std::fs::write(
        dir.join("butler").join("watch.json"),
        r#"{"enabled":true,"paths":["C:/ws"]}"#,
    )
    .ok();
    let config = WatchConfig::load(&dir);
    assert!(config.enabled);
    assert_eq!(config.paths, vec!["C:/ws"]);
    std::fs::remove_dir_all(&dir).ok();
}
