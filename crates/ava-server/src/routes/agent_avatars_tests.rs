//! `agent_avatars` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn parse_accepts_uuid_names() {
    let (ct, cleaned) =
        parse_avatar_name("01936ab1-7c2d-7f3e-9a1b-2c3d4e5f6a7b.webp").expect("uuid webp");
    assert_eq!(ct, "image/webp");
    assert_eq!(cleaned, "01936ab1-7c2d-7f3e-9a1b-2c3d4e5f6a7b.webp");

    let (ct, cleaned) = parse_avatar_name("deadbeef1234.png").expect("hex png");
    assert_eq!(ct, "image/png");
    assert_eq!(cleaned, "deadbeef1234.png");
}

#[test]
fn parse_rejects_traversal_and_bad_names() {
    for bad in [
        "../evil.webp",    // 穿越：stem 含点
        "..\\evil.webp",   // 反斜杠穿越
        "/etc/passwd.png", // 绝对路径
        ".webp",           // 空 stem
        "abc.txt",         // 扩展名不在白名单
        "abc.EXE",         // 大写可执行
        "abc..webp",       // 空 ext 段前的点进 stem
        "a b.webp",        // 非法字符
    ] {
        assert!(parse_avatar_name(bad).is_none(), "should reject: {bad}");
    }
}

#[test]
fn content_type_maps_whitelist() {
    assert_eq!(content_type_for("png"), Some("image/png"));
    assert_eq!(content_type_for("jpg"), Some("image/jpeg"));
    assert_eq!(content_type_for("jpeg"), Some("image/jpeg"));
    assert_eq!(content_type_for("webp"), Some("image/webp"));
    assert_eq!(content_type_for("gif"), None);
    assert_eq!(content_type_for(""), None);
}
