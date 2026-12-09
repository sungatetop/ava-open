//! `workspace` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_ws_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // 与 Workspace::new 的内部规范化对齐：canonicalize 展开 8.3 短名
    // （CI 上 temp_dir 形如 C:\Users\RUNNER~1\...）并去除 verbatim 前缀，
    // 否则已存在根（长名）与未存在目标（短名字面）比较会误判逃逸。
    canonicalize_or(dir)
}

#[test]
fn relative_path_resolves_within_primary() {
    let ws = Workspace::new(tmpdir("rel"));
    match ws.resolve("foo/bar.txt") {
        Resolved::Within { rel, .. } => assert_eq!(rel, "foo/bar.txt"),
        _ => panic!("expected within"),
    }
}

#[test]
fn parent_traversal_escapes() {
    let ws = Workspace::new(tmpdir("esc"));
    assert!(matches!(ws.resolve("../outside.txt"), Resolved::Escaped));
}

#[test]
fn granted_root_allows_absolute_path() {
    let root = tmpdir("grant");
    let sub = root.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let ws = Workspace::new(tmpdir("grant_primary"));
    ws.grant(&root);
    let abs = sub.join("a.txt");
    std::fs::write(&abs, "x").unwrap();
    match ws.resolve(&abs.to_string_lossy()) {
        Resolved::Within { abs: a, .. } => assert_eq!(a, canonicalize_or(abs)),
        _ => panic!("expected within granted root"),
    }
}

#[test]
fn not_yet_existing_absolute_file_within_root_resolves() {
    // 回归：根目录经 canonicalize 得到 Windows verbatim 前缀（\\?\C:\...），
    // 而尚不存在的新文件 canonicalize 失败回退无前缀原始路径，前缀不一致
    // 曾被误判逃逸（WriteFile 报 "path escapes the workspace"）。
    let root = tmpdir("verbatim");
    let ws = Workspace::new(&root);
    let target = root.join("AI行业资讯摘要_2026-09-08.md");
    match ws.resolve(&target.to_string_lossy()) {
        Resolved::Within { abs, rel } => {
            assert_eq!(abs, target);
            assert_eq!(rel, "AI行业资讯摘要_2026-09-08.md");
        }
        _ => panic!("expected within for not-yet-existing absolute path"),
    }
}

#[test]
fn sibling_directory_with_matching_prefix_escapes() {
    // 组件边界：`Ava3x` 不是 `Ava3` 的子路径，前缀相似必须仍然拒绝。
    let root = tmpdir("boundary");
    let ws = Workspace::new(&root);
    let sibling = root.with_file_name(format!("{}x", root.file_name().unwrap().to_string_lossy()));
    let target = sibling.join("f.md");
    assert!(matches!(ws.resolve(&target.to_string_lossy()), Resolved::Escaped));
}

#[cfg(windows)]
#[test]
fn case_insensitive_prefix_on_windows() {
    // Windows 大小写不敏感：LLM 回显 `C:\WS` 与磁盘 `C:\ws` 应视为同根。
    let root = tmpdir("case");
    let ws = Workspace::new(&root);
    let upper = root.to_string_lossy().to_ascii_uppercase();
    let upper_target = format!("{upper}\\f.md");
    // abs 保留用户输入大小写（未存在路径不做规范化回写），rel 为根内相对路径。
    match ws.resolve(&upper_target) {
        Resolved::Within { rel, .. } => assert_eq!(rel, "f.md"),
        _ => panic!("expected within for case-differing absolute path"),
    }
}

#[test]
fn parent_traversal_in_not_existing_path_escapes() {
    // 未存在路径的 `..` 穿越同样必须拒绝（canonicalize 失败后保留原组件）。
    let root = tmpdir("traverse");
    let ws = Workspace::new(&root);
    assert!(matches!(ws.resolve("../outside.md"), Resolved::Escaped));
}

#[test]
fn resolve_any_relative_within_primary_returns_rel_display() {
    // 读取类工具无边界解析：根内相对路径返回绝对路径 + 根内相对展示。
    let root = tmpdir("any_rel");
    let ws = Workspace::new(&root);
    let target = root.join("docs/report.docx");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, "x").unwrap();
    let (abs, display) = ws.resolve_any("docs/report.docx");
    assert_eq!(abs, canonicalize_or(target));
    assert_eq!(display, "docs/report.docx");
}

#[test]
fn resolve_any_absolute_outside_root_returns_abs_display() {
    // 根外绝对路径（如系统缓存目录中的附件）原样解析，展示为绝对路径。
    let root = tmpdir("any_outside");
    let ws = Workspace::new(&root);
    let outside = tmpdir("any_outside_target").join("att-x-notes.txt");
    std::fs::write(&outside, "x").unwrap();
    let expected = canonicalize_or(outside);
    let (abs, display) = ws.resolve_any(&expected.to_string_lossy());
    assert_eq!(abs, expected);
    assert_eq!(display, expected.to_string_lossy());
}

#[test]
fn resolve_any_parent_traversal_resolves_without_error() {
    // resolve_any 不做边界拒绝：`..` 穿越仍解析出绝对路径（读取类工具
    // 由调用方自行决定成败），display 与 abs 一致（未存在目标不归一化组件）。
    let root = tmpdir("any_traverse");
    let ws = Workspace::new(&root);
    let (abs, display) = ws.resolve_any("../outside.md");
    assert!(abs.is_absolute());
    assert_eq!(abs.file_name().unwrap().to_string_lossy(), "outside.md");
    assert_eq!(display, abs.to_string_lossy());
}
