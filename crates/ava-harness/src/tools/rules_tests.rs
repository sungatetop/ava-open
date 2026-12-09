//! `rules` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::json;

#[test]
fn parse_tool_name_rule() {
    let r = PermissionRule::parse("allow:ReadFile").unwrap();
    assert_eq!(r.behavior, RuleBehavior::Allow);
    assert_eq!(r.matcher, RuleMatch::ToolName { tool: "ReadFile".into() });
}

#[test]
fn parse_command_rule() {
    let r = PermissionRule::parse("deny:PowerShell:rm -rf *").unwrap();
    assert_eq!(r.behavior, RuleBehavior::Deny);
    assert_eq!(
        r.matcher,
        RuleMatch::Command { tool: "PowerShell".into(), pattern: "rm -rf *".into() }
    );
}

#[test]
fn parse_path_rule() {
    let r = PermissionRule::parse("ask:EditFile:src/**").unwrap();
    assert_eq!(
        r.matcher,
        RuleMatch::Path { tool: "EditFile".into(), glob: "src/**".into() }
    );
}

#[test]
fn parse_invalid_returns_none() {
    assert!(PermissionRule::parse("").is_none());
    assert!(PermissionRule::parse("bogus:ReadFile").is_none());
    assert!(PermissionRule::parse("allow").is_none());
}

#[test]
fn command_prefix_matching() {
    assert!(command_matches("git *", "git status"));
    assert!(command_matches("git *", "git commit -m x"));
    assert!(command_matches("git", "git status"));
    assert!(!command_matches("git *", "npm install"));
}

#[test]
fn glob_star_matching() {
    assert!(glob_matches("src/**", "src/utils/foo.rs"));
    assert!(glob_matches("src/**", "src/foo.rs"));
    assert!(!glob_matches("src/**", "lib/foo.rs"));
    assert!(glob_matches("*.rs", "main.rs"));
    assert!(!glob_matches("*.rs", "src/main.rs"));
}

#[test]
fn engine_evaluate_priority_and_behavior() {
    let mut engine = RuleEngine::new();
    // 低优先级来源：允许 ReadFile。
    engine.add_parsed(vec!["allow:ReadFile".to_string()]);
    // 高优先级来源：deny 特定命令。
    engine.add_parsed(vec!["deny:PowerShell:rm -rf *".to_string()]);

    assert_eq!(
        engine.evaluate("ReadFile", &json!({"path": "a.txt"})),
        Some(RuleBehavior::Allow)
    );
    assert_eq!(
        engine.evaluate("PowerShell", &json!({"command": "rm -rf /"})),
        Some(RuleBehavior::Deny)
    );
    // 无匹配。
    assert_eq!(engine.evaluate("Glob", &json!({})), None);
}

#[test]
fn engine_later_rule_overrides() {
    let mut engine = RuleEngine::new();
    engine.add_parsed(vec!["allow:EditFile".to_string()]);
    engine.add_parsed(vec!["deny:EditFile:src/**".to_string()]);
    // 高优先级 deny 覆盖 allow。
    assert_eq!(
        engine.evaluate("EditFile", &json!({"path": "src/secret.rs"})),
        Some(RuleBehavior::Deny)
    );
    // 未命中的路径仍走 allow。
    assert_eq!(
        engine.evaluate("EditFile", &json!({"path": "other/x.rs"})),
        Some(RuleBehavior::Allow)
    );
}
