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
    // 宿主取 OS temp 的父目录——temp 整体已默认授权，temp 内的「兄弟目录」
    // 仍在授权根内，逃逸前提不成立。
    let host = canonicalize_or(std::env::temp_dir())
        .parent()
        .map(std::path::Path::to_path_buf)
        .expect("temp root must have a parent");
    let root = host.join(format!("ava_ws_boundary_{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let ws = Workspace::new(&root);
    let sibling = root.with_file_name(format!("{}x", root.file_name().unwrap().to_string_lossy()));
    let target = sibling.join("f.md");
    assert!(matches!(ws.resolve(&target.to_string_lossy()), Resolved::Escaped));
    let _ = std::fs::remove_dir_all(&root);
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

#[test]
fn os_temp_root_and_any_subdir_is_granted_by_default() {
    // OS 临时目录整体是「临时工作目录」：一次性脚本/探针/中间产物可能落在其
    // 任意子目录（含其它工具创建的、尚不存在的目录）。工具侧边界校验须与 OS
    // 沙箱的「workspace + OS temp」写根同口径，写 temp 任意子目录不应被判逃逸
    // （回归：WriteFile 写 temp\ava-scratch 被拒后扩大为整个 temp）。
    let ws = Workspace::new(tmpdir("temp_primary"));
    // temp 根按 Workspace::new 同样方式规范化，目标路径从其派生，避免 CI 上
    // 8.3 短名与规范名前缀不一致误判。
    let temp_root = canonicalize_or(std::env::temp_dir());
    // 已存在的子目录（专用 scratch 根仍在 temp 内）。
    let existing = temp_root.join("ava-scratch").join(format!("smoke_{}.mjs", std::process::id()));
    match ws.resolve(&existing.to_string_lossy()) {
        Resolved::Within { abs, rel } => {
            assert_eq!(abs, canonicalize_or(existing));
            assert_eq!(rel, format!("ava-scratch/smoke_{}.mjs", std::process::id()));
        }
        other => panic!("expected temp subdir within workspace, got {other:?}"),
    }
    // 尚不存在的一层/多层新子目录同样必须在根内（未存在目标不做规范化，
    // 字面回传）。
    let fresh = temp_root
        .join(format!("ava_ws_probe_{}", std::process::id()))
        .join("nested")
        .join("probe.mjs");
    match ws.resolve(&fresh.to_string_lossy()) {
        Resolved::Within { abs, rel } => {
            assert_eq!(abs, fresh);
            assert_eq!(rel, format!("ava_ws_probe_{}/nested/probe.mjs", std::process::id()));
        }
        other => panic!("expected not-yet-existing temp subdir within workspace, got {other:?}"),
    }
}
