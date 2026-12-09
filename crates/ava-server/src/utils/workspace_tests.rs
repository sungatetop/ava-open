//! `workspace` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use serial_test::serial;

use std::fs;

/// 测试沙箱：临时目录，测试结束清理。
struct TempRoot(PathBuf);

impl TempRoot {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("ava_workspace_{}_{}", name, std::process::id()));
        fs::create_dir_all(dir.join("inner")).expect("create temp root");
        // 与 resolve_allowed_absolute 返回形态对齐：canonicalize 展开
        // 8.3 短名（CI 上 temp_dir 可能是 RUNNER~1）与符号链接。
        let dir = strip_verbatim_prefix(dir.canonicalize().expect("canonicalize temp root"));
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
#[serial]
fn absolute_inside_root_is_allowed() {
    let root = TempRoot::new("inside");
    let file = root.path().join("inner").join("a.png");
    fs::write(&file, b"x").expect("write file");

    let resolved = resolve_allowed_absolute(&[root.path().to_path_buf()], &file.to_string_lossy())
        .expect("inside root should be allowed");
    assert_eq!(resolved, file);
}

#[test]
#[serial]
fn absolute_non_existing_under_root_is_allowed() {
    let root = TempRoot::new("non_existing");
    // write/mkdir 场景：目标尚不存在，按字面归一化比较。
    let target = root.path().join("new_dir").join("out.png");
    let resolved =
        resolve_allowed_absolute(&[root.path().to_path_buf()], &target.to_string_lossy())
            .expect("non-existing under root should be allowed");
    assert_eq!(resolved, target);
}

#[test]
#[serial]
fn absolute_outside_root_is_rejected() {
    let root = TempRoot::new("outside");
    let outside = std::env::temp_dir().join(format!("ava_outside_{}", std::process::id()));
    assert!(
        !resolve_allowed_absolute(&[root.path().to_path_buf()], &outside.to_string_lossy()).is_ok()
    );
}

#[test]
#[serial]
fn absolute_parent_dir_is_rejected() {
    let root = TempRoot::new("parentdir");
    let escape = root.path().join("..").join("escape.png");
    let err = resolve_allowed_absolute(&[root.path().to_path_buf()], &escape.to_string_lossy())
        .expect_err(".. should be rejected");
    assert_eq!(err.0, StatusCode::BAD_REQUEST);
}

#[test]
#[serial]
fn relative_path_is_rejected() {
    let root = TempRoot::new("relative");
    let err = resolve_allowed_absolute(&[root.path().to_path_buf()], "assets/a.png")
        .expect_err("relative path should be rejected");
    assert_eq!(err.0, StatusCode::BAD_REQUEST);
}

#[cfg(windows)]
#[test]
#[serial]
fn verbatim_and_case_and_slash_variants_match() {
    let root = TempRoot::new("variants");
    // 注册表里的 verbatim 前缀根 + 正斜杠/大小写变体的目标，都应命中同一根。
    let verbatim_root = PathBuf::from(format!(r"\\?\{}", root.path().display()));
    let target = format!(
        "{}/inner/a.png",
        root.path().display().to_string().replace('\\', "/")
    );

    let resolved =
        resolve_allowed_absolute(&[verbatim_root], &target).expect("variant should match");
    assert!(resolved.starts_with(root.path()));
}

#[test]
#[serial]
fn readonly_outside_root_is_allowed_for_existing_file() {
    let root = TempRoot::new("readonly_outside");
    // 白名单外的既有文件（如工具产物写到系统临时目录）：只读预览放行。
    let outside_dir = std::env::temp_dir().join(format!("ava_readonly_out_{}", std::process::id()));
    fs::create_dir_all(&outside_dir).expect("create outside dir");
    let outside = outside_dir.join("render.png");
    fs::write(&outside, b"png").expect("write file");

    let resolved =
        resolve_readonly_absolute(&[root.path().to_path_buf()], &outside.to_string_lossy())
            .expect("outside file should be allowed for readonly preview");
    assert_eq!(
        resolved,
        strip_verbatim_prefix(outside.canonicalize().expect("canonicalize"))
    );
    let _ = fs::remove_dir_all(&outside_dir);
}

#[test]
#[serial]
fn readonly_inside_root_still_resolves_via_whitelist() {
    let root = TempRoot::new("readonly_inside");
    let file = root.path().join("inner").join("a.png");
    fs::write(&file, b"x").expect("write file");

    let resolved = resolve_readonly_absolute(&[root.path().to_path_buf()], &file.to_string_lossy())
        .expect("inside root should resolve");
    assert_eq!(resolved, file);
}

#[test]
#[serial]
fn readonly_rejects_parent_dir_and_relative() {
    let root = TempRoot::new("readonly_reject");
    let escape = root.path().join("..").join("escape.png");
    let err = resolve_readonly_absolute(&[root.path().to_path_buf()], &escape.to_string_lossy())
        .expect_err(".. should be rejected even for readonly");
    assert_eq!(err.0, StatusCode::BAD_REQUEST);

    let err2 = resolve_readonly_absolute(&[root.path().to_path_buf()], "assets/a.png")
        .expect_err("relative path should be rejected");
    assert_eq!(err2.0, StatusCode::BAD_REQUEST);
}
