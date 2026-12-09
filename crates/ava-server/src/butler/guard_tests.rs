//! `guard` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::{classify, load_config, GuardConfig};
use serial_test::serial;
use std::path::Path;

#[test]
#[serial]
fn defaults_denies_publish_push_and_batch_delete() {
    let cfg = GuardConfig::defaults();
    for command in [
        "git push origin main",
        "npm publish",
        "cargo publish --allow-dirty",
        "docker push repo:tag",
        "rm -rf ./build",
        "Remove-Item -Recurse -Force dist",
        "sudo apt install",
        "chmod 777 /etc/passwd",
    ] {
        assert!(
            classify("shell", Some(command), &cfg).is_some(),
            "应命中硬护栏: {command}"
        );
    }
}

#[test]
#[serial]
fn defaults_allows_build_test_and_read() {
    let cfg = GuardConfig::defaults();
    for command in [
        "cargo test -p ava-server",
        "npm run build",
        "git status",
        "git commit -m fix",
        "ls -la",
    ] {
        assert!(
            classify("shell", Some(command), &cfg).is_none(),
            "不应命中硬护栏: {command}"
        );
    }
    // 无命令参数（非 shell 工具）不按命令面分类。
    assert!(classify("read_file", None, &cfg).is_none());
}

#[test]
#[serial]
fn classify_is_case_insensitive_on_command() {
    let cfg = GuardConfig::defaults();
    assert!(classify("shell", Some("GIT PUSH --force"), &cfg).is_some());
    assert!(classify("shell", Some("RM -RF /tmp/x"), &cfg).is_some());
}

#[test]
#[serial]
fn merged_override_only_tightens() {
    let extra = GuardConfig {
        deny_tools: vec!["payment_tool".to_string()],
        deny_command_patterns: vec!["curl".to_string()],
    };
    let merged = GuardConfig::defaults().merged(extra);
    // 追加项生效（工具名大小写不敏感）。
    assert!(classify("Payment_Tool", None, &merged).is_some());
    assert!(classify("shell", Some("echo curl"), &merged).is_some());
    // 默认项保留（无放宽通道）。
    assert!(classify("shell", Some("git push"), &merged).is_some());
}

#[test]
#[serial]
fn hit_carries_matched_rule() {
    let cfg = GuardConfig::defaults();
    let hit = classify("shell", Some("git push origin"), &cfg).expect("应命中");
    assert!(hit.rule.contains("git push"));
}

#[test]
#[serial]
fn load_missing_file_falls_back_to_defaults() {
    let dir = std::env::temp_dir().join(format!("ava_guard_missing_{}", std::process::id()));
    let cfg = load_config(&dir);
    assert_eq!(cfg, GuardConfig::defaults());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn load_invalid_json_falls_back_fail_closed() {
    let dir = std::env::temp_dir().join(format!("ava_guard_bad_{}", std::process::id()));
    std::fs::create_dir_all(dir.join(crate::butler::BUTLER_DIR)).unwrap();
    std::fs::write(
        dir.join(crate::butler::BUTLER_DIR).join(super::GUARD_FILE),
        "{not json",
    )
    .unwrap();
    assert_eq!(load_config(&dir), GuardConfig::defaults());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn load_override_file_adds_rules() {
    let dir = std::env::temp_dir().join(format!("ava_guard_extra_{}", std::process::id()));
    std::fs::create_dir_all(dir.join(crate::butler::BUTLER_DIR)).unwrap();
    std::fs::write(
        dir.join(crate::butler::BUTLER_DIR).join(super::GUARD_FILE),
        r#"{"deny_tools":["payment_tool"],"deny_command_patterns":["kubectl delete"]}"#,
    )
    .unwrap();
    let cfg = load_config(&dir);
    assert!(classify("payment_tool", None, &cfg).is_some());
    assert!(classify("shell", Some("kubectl delete pods"), &cfg).is_some());
    assert!(classify("shell", Some("git push"), &cfg).is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn missing_data_dir_is_tolerated() {
    let dir = Path::new("Z:\\ava_definitely_missing_guard_dir");
    assert_eq!(load_config(dir), GuardConfig::defaults());
}
