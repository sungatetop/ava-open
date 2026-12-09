//! `frontmatter` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn parses_frontmatter_and_body() {
    let content = "---\nname: User Role\ndescription: user is a data scientist\ntype: user\n---\n\nBody text here";
    let p = parse_frontmatter(content);
    assert_eq!(p.fm.name, "User Role");
    assert_eq!(p.fm.description, "user is a data scientist");
    assert_eq!(p.fm.memory_type, Some(MemoryType::User));
    assert_eq!(p.body.trim(), "Body text here");
}

#[test]
fn no_frontmatter_returns_empty_fm_and_full_body() {
    let p = parse_frontmatter("just body");
    assert_eq!(p.fm.name, "");
    assert_eq!(p.fm.memory_type, None);
    assert_eq!(p.body, "just body");
}

#[test]
fn unknown_type_degrades_to_none() {
    let content = "---\nname: X\ndescription: d\ntype: bogus\n---\nbody";
    let p = parse_frontmatter(content);
    assert_eq!(p.fm.memory_type, None);
}

#[test]
fn render_roundtrips() {
    let fm = MemoryFrontmatter {
        name: "Foo".into(),
        description: "bar".into(),
        memory_type: Some(MemoryType::Project),
    };
    let rendered = render_frontmatter(&fm, "some body");
    assert!(rendered.starts_with("---\nname: Foo\ndescription: bar\ntype: project\n---"));
    assert!(rendered.trim_end().ends_with("some body"));
    let parsed = parse_frontmatter(&rendered);
    assert_eq!(parsed.fm.name, "Foo");
    assert_eq!(parsed.fm.memory_type, Some(MemoryType::Project));
    assert_eq!(parsed.body.trim(), "some body");
}

#[test]
fn strips_html_comments_but_keeps_code_block() {
    let content = "before <!-- secret --> after";
    assert_eq!(strip_html_comments(content), "before  after");
    let code = "```\n<!-- not a comment -->\n```";
    assert!(strip_html_comments(code).contains("<!-- not a comment -->"));
}
