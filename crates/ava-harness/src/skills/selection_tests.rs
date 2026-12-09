//! `selection` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn explicit_mentions_parsed_and_deduped() {
    let input = "use $code-review and $pdf-tool and $code-review again";
    let mentions = collect_explicit_skill_mentions(input);
    assert_eq!(
        mentions,
        vec![
            SkillMention { name: "code-review".into(), kind: MentionKind::Explicit },
            SkillMention { name: "pdf-tool".into(), kind: MentionKind::Explicit },
        ]
    );
}

#[test]
fn explicit_mentions_ignore_plain_dollar() {
    // $5、$var、$a 不算技能提及。
    assert!(collect_explicit_skill_mentions("cost $5 and $var and $a").is_empty());
}

#[test]
fn explicit_mentions_allow_underscore_dot() {
    let mentions = collect_explicit_skill_mentions("run $my_skill.v2 now");
    assert_eq!(mentions[0].name, "my_skill.v2");
}

#[test]
fn implicit_detection_from_skills_path() {
    let m = detect_implicit_skill_invocation("cat ~/.ava-ai/skills/review/SKILL.md").unwrap();
    assert_eq!(m.name, "review");
    assert_eq!(m.kind, MentionKind::Implicit);
}

#[test]
fn implicit_none_for_unrelated_command() {
    assert!(detect_implicit_skill_invocation("ls -la").is_none());
}
