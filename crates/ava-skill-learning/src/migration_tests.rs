//! `migration` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use std::fs;
use std::path::{Path, PathBuf};

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_sl_migration_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn options(root: &Path) -> crate::observation::ObservationStoreOptions {
    crate::observation::ObservationStoreOptions {
        root_dir: Some(root.to_path_buf()),
        ..Default::default()
    }
}

/// Windows 上刚被 rename 替换的条目可能仍留在目录枚举中（pending delete），
/// 紧随其后的 `remove_dir_all` 会报 DirectoryNotEmpty；短暂重试后放弃。
fn cleanup(root: &Path) {
    for _ in 0..5 {
        if fs::remove_dir_all(root).is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[test]
fn migrates_project_dirs_and_registry_ids() {
    let root = tmpdir("dirs");
    let old = "src-tauri-0123abcd0123abcd";
    let new = "--C-ws-demo--";

    // 项目目录 + instinct 文件（内含 project_id 字段）。
    let instinct_dir = root.join("projects").join(old).join("instincts").join("personal");
    fs::create_dir_all(&instinct_dir).unwrap();
    fs::write(
        instinct_dir.join("i1.json"),
        format!(r#"{{"id":"i1","project_id":"{old}","rule":"prefer small diffs"}}"#),
    )
    .unwrap();
    // 注册表（projectId 字段）。
    fs::create_dir_all(root.join("projects")).unwrap();
    fs::write(
        root.join("projects.json"),
        format!(r#"{{"version":1,"updatedAt":0,"projects":{{"identity":{{"projectId":"{old}","projectName":"demo"}}}}}}"#),
    )
    .unwrap();

    let (dirs, files) = migrate_legacy_project_ids(Some(&root), &[(old.to_string(), new.to_string())])
        .unwrap();
    assert_eq!(dirs, 1);
    assert_eq!(files, 2);

    // 目录已重命名，instinct 的 project_id 已改写。
    assert!(root.join("projects").join(new).join("instincts").join("personal").join("i1.json").exists());
    assert!(!root.join("projects").join(old).exists());
    let instinct: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(root.join("projects").join(new).join("instincts").join("personal").join("i1.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(instinct["project_id"], new);
    // 注册表 projectId 已改写，identity 键保持不变。
    let registry: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(root.join("projects.json")).unwrap()).unwrap();
    assert_eq!(registry["projects"]["identity"]["projectId"], new);
    assert!(registry["projects"].get("identity").is_some());

    // 重复执行幂等（无变更）。
    let again =
        migrate_legacy_project_ids(Some(&root), &[(old.to_string(), new.to_string())]).unwrap();
    assert_eq!(again, (0, 0));
    cleanup(&root);
}

#[test]
fn skips_when_target_exists_or_root_missing() {
    // 数据根不存在 → 空迁移。
    let missing = tmpdir("missing_root");
    fs::remove_dir_all(&missing).unwrap();
    assert_eq!(
        migrate_legacy_project_ids(Some(&missing), &[("a-0123abcd0123abcd".to_string(), "--b--".to_string())])
            .unwrap(),
        (0, 0)
    );

    // 目标目录已存在 → 不覆盖。
    let root = tmpdir("target_exists");
    fs::create_dir_all(root.join("projects").join("old-0123abcd0123abcd")).unwrap();
    fs::create_dir_all(root.join("projects").join("--new--")).unwrap();
    fs::write(root.join("projects").join("--new--").join("keep.json"), "keep").unwrap();
    let (dirs, _) =
        migrate_legacy_project_ids(Some(&root), &[("old-0123abcd0123abcd".to_string(), "--new--".to_string())])
            .unwrap();
    assert_eq!(dirs, 0);
    assert!(root.join("projects").join("old-0123abcd0123abcd").is_dir());
    assert!(options(&root).root_dir.is_some()); // options 构造路径可用
    cleanup(&root);
}
