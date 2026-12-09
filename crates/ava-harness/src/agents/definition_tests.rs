//! `definition` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn parses_agent_frontmatter_hooks() {
    let content = r#"---
name: code-review
description: Review code.
hooks:
  PreToolUse:
    - matcher: Write|Edit
      hooks:
        - type: command
          command: guard.sh
---
You are a reviewer."#;
    let def = parse_agent_markdown(content, AgentSource::User)
        .unwrap()
        .expect("should parse");
    assert_eq!(def.agent_type, "code-review");
    assert!(def.hooks.contains_key(&crate::hooks::HookEvent::PreToolUse));
    assert_eq!(def.hooks[&crate::hooks::HookEvent::PreToolUse].len(), 1);
    assert_eq!(
        def.hooks[&crate::hooks::HookEvent::PreToolUse][0].matcher.as_deref(),
        Some("Write|Edit")
    );
}

#[test]
fn agent_without_hooks_has_empty_config() {
    let content = "---\nname: basic\ndescription: A basic agent.\n---\nYou are basic.";
    let def = parse_agent_markdown(content, AgentSource::Project)
        .unwrap()
        .expect("should parse");
    assert!(def.hooks.is_empty());
}