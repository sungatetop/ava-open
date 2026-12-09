//! `runtimes` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serial_test::serial;
use std::io::Write;

fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_runtimes_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// 构造一个 zip 归档：`entries` 为 (路径, 内容) 列表。
fn write_archive(path: &Path, entries: &[(&str, &str)]) {
    let file = fs::File::create(path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let options: zip::write::SimpleFileOptions = Default::default();
    for (name, content) in entries {
        zip.start_file(*name, options).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

fn runtime_by_id(id: &str) -> &'static EmbeddedRuntimeSpec {
    EMBEDDED_RUNTIMES.iter().find(|r| r.id == id).unwrap()
}

#[test]
#[serial]
fn runtime_dirs_are_under_data_dir() {
    let data_dir = Path::new("/data");
    assert_eq!(runtime_root(data_dir), PathBuf::from("/data/runtimes"));
    assert_eq!(
        node_runtime_dir(data_dir),
        PathBuf::from("/data/runtimes/node")
    );
    assert_eq!(
        python_runtime_dir(data_dir),
        PathBuf::from("/data/runtimes/python")
    );
}

#[test]
#[serial]
fn info_section_is_none_until_all_runtimes_ready() {
    let root = temp_root("info");
    let data_dir = root.join("home");
    fs::create_dir_all(&data_dir).unwrap();
    // 无运行时：不注入。
    assert!(runtimes_info_section(&data_dir).is_none());

    // 仅 Node 就绪：仍不注入。
    let node_dir = node_runtime_dir(&data_dir);
    let node_entry = if cfg!(windows) {
        "node.exe"
    } else {
        "bin/node"
    };
    fs::create_dir_all(node_dir.join(node_entry).parent().unwrap()).unwrap();
    fs::write(node_dir.join(node_entry), "stub").unwrap();
    assert!(runtimes_info_section(&data_dir).is_none());

    // Python 也就绪：注入并包含两个绝对路径。
    let python_dir = python_runtime_dir(&data_dir);
    let python_entry = if cfg!(windows) {
        "python.exe"
    } else {
        "bin/python3"
    };
    fs::create_dir_all(python_dir.join(python_entry).parent().unwrap()).unwrap();
    fs::write(python_dir.join(python_entry), "stub").unwrap();
    let section = runtimes_info_section(&data_dir).unwrap();
    assert!(section.contains("# Embedded runtimes"));
    assert!(section.contains(&node_dir.to_string_lossy().to_string()));
    assert!(section.contains(&python_dir.to_string_lossy().to_string()));
    assert!(section.contains("PATH"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn install_is_idempotent_when_entry_exists() {
    let root = temp_root("idempotent");
    let data_dir = root.join("home");
    let archive_dir = root.join("archives");
    fs::create_dir_all(&archive_dir).unwrap();
    // 目标 entry 已存在：即使归档缺失也应直接成功（幂等跳过）。
    let node = runtime_by_id("node");
    let node_entry = if cfg!(windows) {
        "node.exe"
    } else {
        "bin/node"
    };
    let node_dir = node_runtime_dir(&data_dir);
    fs::create_dir_all(node_dir.join(node_entry).parent().unwrap()).unwrap();
    fs::write(node_dir.join(node_entry), "stub").unwrap();
    ensure_runtime_installed(&data_dir, &archive_dir, node).unwrap();
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn install_extracts_flat_archive_and_swaps_atomically() {
    let root = temp_root("flat");
    let data_dir = root.join("home");
    let archive_dir = root.join("archives");
    fs::create_dir_all(&archive_dir).unwrap();
    let node = runtime_by_id("node");
    let node_entry = if cfg!(windows) {
        "node.exe"
    } else {
        "bin/node"
    };
    let entries = [
        (node_entry, "bin"),
        ("lib/util.js", "// util"),
        ("README.md", "node runtime"),
    ];
    let archive_path = archive_dir.join("node.zip");
    write_archive(&archive_path, &entries);

    ensure_runtime_installed(&data_dir, &archive_dir, node).unwrap();

    let node_dir = node_runtime_dir(&data_dir);
    assert!(node_dir.join(node_entry).is_file());
    assert!(node_dir.join("lib/util.js").is_file());
    assert!(node_dir.join("README.md").is_file());
    // staging 残留已清理。
    assert!(!runtime_root(&data_dir)
        .join(".staging")
        .join(format!("{}-0", node.id))
        .exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn install_detects_wrapped_top_level_folder() {
    let root = temp_root("wrapped");
    let data_dir = root.join("home");
    let archive_dir = root.join("archives");
    fs::create_dir_all(&archive_dir).unwrap();
    let node = runtime_by_id("node");
    let node_entry = if cfg!(windows) {
        "node.exe"
    } else {
        "bin/node"
    };
    // 官方发行包布局：外层带一层包装目录，但包装目录内不含入口 → 判定失败。
    let archive_path = archive_dir.join("node.zip");
    write_archive(&archive_path, &[("node-v22/package.json", "{}")]);
    let error = ensure_runtime_installed(&data_dir, &archive_dir, node).unwrap_err();
    assert!(error.contains("missing entry"));

    // 包装目录内含入口 → 识别为运行时根目录，安装到目标位置。
    let wrapped: Vec<(String, &str)> = vec![
        (format!("node-v22/{node_entry}"), "bin"),
        ("node-v22/package.json".to_string(), "{}"),
    ];
    let wrapped_refs: Vec<(&str, &str)> = wrapped.iter().map(|(a, b)| (a.as_str(), *b)).collect();
    write_archive(&archive_path, &wrapped_refs);

    ensure_runtime_installed(&data_dir, &archive_dir, node).unwrap();
    let node_dir = node_runtime_dir(&data_dir);
    assert!(node_dir.join(node_entry).is_file());
    assert!(node_dir.join("package.json").is_file());
    let _ = fs::remove_dir_all(&root);
}

#[cfg(windows)]
#[test]
#[serial]
fn long_paths_are_skipped_on_windows() {
    let long_name = format!("{}.txt", "x".repeat(MAX_ENTRY_PATH_LEN));
    assert!(should_skip_entry(Path::new(&long_name)));
    assert!(!should_skip_entry(Path::new("short.txt")));
}

/// Unix：带权限位的条目解压后应恢复；入口无执行位时由安装兜底补齐。
#[cfg(unix)]
#[test]
#[serial]
fn unix_permissions_are_restored_and_entry_made_executable() {
    use std::os::unix::fs::PermissionsExt;

    let root = temp_root("unix_perm");
    let data_dir = root.join("home");
    let archive_dir = root.join("archives");
    fs::create_dir_all(&archive_dir).unwrap();
    let node = runtime_by_id("node");
    let node_entry = "bin/node";

    let file = fs::File::create(archive_dir.join("node.zip")).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let with_exec: zip::write::SimpleFileOptions =
        zip::write::SimpleFileOptions::default().unix_permissions(0o755);
    zip.start_file("lib/util.js", with_exec).unwrap();
    zip.write_all(b"// util").unwrap();
    let no_exec: zip::write::SimpleFileOptions =
        zip::write::SimpleFileOptions::default().unix_permissions(0o644);
    zip.start_file(node_entry, no_exec).unwrap();
    zip.write_all("bin".as_bytes()).unwrap();
    zip.finish().unwrap();

    ensure_runtime_installed(&data_dir, &archive_dir, node).unwrap();

    let node_dir = node_runtime_dir(&data_dir);
    // 带权限位条目：解压恢复 0755。
    let util_mode = fs::metadata(node_dir.join("lib/util.js"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(util_mode & 0o777, 0o755);
    // 入口条目原无执行位：安装兜底补齐后可执行。
    let entry_mode = fs::metadata(node_dir.join(node_entry))
        .unwrap()
        .permissions()
        .mode();
    assert_ne!(entry_mode & 0o111, 0);

    let _ = fs::remove_dir_all(&root);
}
