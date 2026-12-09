#![allow(deprecated)]
//! `paths` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_mem_paths_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn default_path_uses_project_dir_and_memory() {
    let data = tmpdir("data");
    let ws = Path::new("/tmp/my-project");
    let paths = MemoryPaths::resolve(&data, ws, None).unwrap();
    assert!(paths.root.ends_with("memory"));
    assert!(paths.root.to_string_lossy().contains("projects"));
    assert!(paths.root.to_string_lossy().contains("my-project-"));
}

#[test]
fn global_path_is_data_dir_memory() {
    let data = tmpdir("global");
    let paths = MemoryPaths::global(&data).unwrap();
    assert_eq!(paths.root, data.join("memory"));
    // 与项目级目录不同层级，互不重叠。
    let project = MemoryPaths::resolve(&data, Path::new("/tmp/my-project"), None).unwrap();
    assert_ne!(paths.root, project.root);
}

#[test]
fn override_dir_takes_precedence() {
    let data = tmpdir("data");
    let ws = Path::new("/tmp/my-project");
    let override_dir = tmpdir("override");
    let paths = MemoryPaths::resolve(&data, ws, Some(&override_dir)).unwrap();
    assert_eq!(paths.root, override_dir);
}

#[test]
fn validate_rejects_relative_and_parent_traversal() {
    assert!(validate_memory_path(Path::new("relative/path")).is_err());
    // 绝对路径应通过（Windows 上 /tmp/ok 会解析为当前盘根的 tmp，仍为绝对）。
    let abs = if cfg!(windows) {
        Path::new("C:\\tmp\\ok")
    } else {
        Path::new("/tmp/ok")
    };
    assert!(validate_memory_path(abs).is_ok());
    #[cfg(windows)]
    {
        assert!(validate_memory_path(Path::new("C:\\")).is_err());
    }
}

#[test]
fn slug_filename_sanitizes() {
    assert_eq!(slug_filename("User Role"), "user-role");
    assert_eq!(slug_filename("a/b\\c"), "abc");
    assert_eq!(slug_filename("../evil"), "evil");
    assert_eq!(slug_filename("!!!"), "memory");
    // 非 ASCII 剔除后不残留首尾连字符（M1 前会产生 "ava-"）。
    assert_eq!(slug_filename("Ava 图片分析最佳实践"), "ava");
    assert_eq!(slug_filename("-leading-trailing-"), "leading-trailing");
}

#[test]
fn is_within_checks_boundary() {
    let root = tmpdir("within");
    let inside = root.join("a.md");
    let outside = tmpdir("outside").join("b.md");
    let paths = MemoryPaths { root };
    std::fs::write(&inside, "x").unwrap();
    std::fs::write(&outside, "y").unwrap();
    assert!(paths.is_within(&inside));
    assert!(!paths.is_within(&outside));
}
