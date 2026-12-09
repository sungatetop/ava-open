//! `rules` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use serde_json::json;
use serial_test::serial;

#[test]
#[serial]
fn tool_rule_matches_by_name_only() {
    let r = Rule::tool("WriteFile", RuleBehavior::Allow);
    assert!(r.matches("WriteFile", &json!({})));
    assert!(!r.matches("EditFile", &json!({})));
}

#[test]
#[serial]
fn command_pattern_matches_prefix_and_wildcard() {
    let r = Rule {
        tool: "PowerShell".into(),
        pattern: Some(Pattern::Command("git ".into())),
        behavior: RuleBehavior::Allow,
    };
    assert!(r.matches("PowerShell", &json!({"command": "git status"})));
    assert!(!r.matches("PowerShell", &json!({"command": "npm install"})));
    // 缺 command 参数失败关闭。
    assert!(!r.matches("PowerShell", &json!({})));
}

#[test]
#[serial]
fn path_pattern_matches_glob() {
    let r = Rule {
        tool: "EditFile".into(),
        pattern: Some(Pattern::Path("src/**".into())),
        behavior: RuleBehavior::Allow,
    };
    assert!(r.matches("EditFile", &json!({"path": "src/utils/foo.rs"})));
    assert!(!r.matches("EditFile", &json!({"path": "lib/foo.rs"})));
}

#[test]
#[serial]
fn deny_hit_takes_priority_over_allow_hit() {
    let rules = SessionRuleSet {
        rules: vec![
            Rule::tool("PowerShell", RuleBehavior::Allow),
            Rule {
                tool: "PowerShell".into(),
                pattern: Some(Pattern::Command("rm ".into())),
                behavior: RuleBehavior::Deny,
            },
        ],
        risk_overrides: HashMap::new(),
    };
    assert!(rules.deny_hit("PowerShell", &json!({"command": "rm -rf /"})));
    // 全匹配 allow 条目对任意命令同样命中；deny > allow 的优先级由引擎保证。
    assert!(rules.allow_hit("PowerShell", &json!({"command": "rm -rf /"})));
    assert!(rules.allow_hit("PowerShell", &json!({"command": "git log"})));
    assert!(!rules.deny_hit("PowerShell", &json!({"command": "git log"})));
}

#[test]
#[serial]
fn new_format_roundtrip_keeps_patterns() {
    let set = SessionRuleSet {
        rules: vec![Rule {
            tool: "PowerShell".into(),
            pattern: Some(Pattern::Command("git ".into())),
            behavior: RuleBehavior::Allow,
        }],
        risk_overrides: HashMap::new(),
    };
    let json = serde_json::to_string(&set).unwrap();
    assert!(json.contains("command"));
    let back: SessionRuleSet = serde_json::from_str(&json).unwrap();
    assert_eq!(back, set);
}

#[test]
#[serial]
fn rule_store_roundtrips_to_workspace() {
    let tmp = std::env::temp_dir().join(format!("ava_perm_rules_{}", std::process::id()));
    let store = PermissionRuleStore::new(tmp.clone());
    let rules = SessionRuleSet {
        rules: vec![Rule::tool("a", RuleBehavior::Allow)],
        risk_overrides: HashMap::new(),
    };
    store.save(&rules).unwrap();
    assert_eq!(store.load().rules, rules.rules);
    let _ = std::fs::remove_dir_all(&tmp);
}
