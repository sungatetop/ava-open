//! `migration` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::transcript::project_key;
use std::fs;

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_migration_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Windows 上刚被 rename 的条目可能仍留在目录枚举中（pending delete），
/// 紧随其后的 `remove_dir_all` 会报 DirectoryNotEmpty；短暂重试后放弃。
fn cleanup(root: &Path) {
    for _ in 0..5 {
        if fs::remove_dir_all(root).is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn legacy_name(workspace: &str) -> String {
    legacy_project_dir_id(Path::new(workspace))
}

#[test]
fn renames_legacy_dir_when_workspace_known() {
    let root = tmpdir("rename");
    let ws = r"C:\ws\demo-one";
    let legacy = legacy_name(ws);
    let dir = root.join("projects").join(&legacy);
    fs::create_dir_all(dir.join("memory")).unwrap();
    fs::write(dir.join("s1.jsonl"), "{}\n").unwrap();

    let records = migrate_legacy_project_dirs(&root, &[ws.to_string()]).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].workspace.as_deref(), Some(ws));
    assert_eq!(
        records[0].action,
        LegacyMigrationAction::Renamed { to: project_key(ws) }
    );
    let new_dir = root.join("projects").join(project_key(ws));
    assert!(new_dir.join("s1.jsonl").exists());
    assert!(new_dir.join("memory").is_dir());
    assert!(!root.join("projects").join(&legacy).exists());
    cleanup(&root);
}

#[test]
fn merges_into_existing_target_and_keeps_conflicts() {
    let root = tmpdir("merge");
    let ws = r"C:\ws\demo-two";
    let legacy = legacy_name(ws);
    let new_key = project_key(ws);
    let src = root.join("projects").join(&legacy);
    let dst = root.join("projects").join(&new_key);
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();
    fs::write(src.join("a.jsonl"), "src").unwrap();
    fs::write(src.join("c.jsonl"), "src-c").unwrap();
    fs::write(dst.join("b.jsonl"), "dst").unwrap();
    fs::write(dst.join("c.jsonl"), "dst-c").unwrap();

    let records = migrate_legacy_project_dirs(&root, &[ws.to_string()]).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].action,
        LegacyMigrationAction::Merged { to: dst.to_string_lossy().to_string(), moved: 1, skipped: 1 }
    );
    // 不冲突子项已并入；冲突子项保留 dst 侧原值。
    assert_eq!(fs::read_to_string(dst.join("a.jsonl")).unwrap(), "src");
    assert_eq!(fs::read_to_string(dst.join("b.jsonl")).unwrap(), "dst");
    assert_eq!(fs::read_to_string(dst.join("c.jsonl")).unwrap(), "dst-c");
    // 冲突残留留在源目录备查。
    assert_eq!(fs::read_to_string(src.join("c.jsonl")).unwrap(), "src-c");
    cleanup(&root);
}

#[test]
fn leaves_unmatched_and_non_legacy_dirs_untouched() {
    let root = tmpdir("unmatched");
    let unmatched = root.join("projects").join("acp-smoke-ws-73996ee225906ef");
    let already_new = root.join("projects").join("--C-ws-demo--");
    fs::create_dir_all(unmatched.join("memory")).unwrap();
    fs::create_dir_all(&already_new).unwrap();

    let records = migrate_legacy_project_dirs(&root, &[r"C:\ws\other".to_string()]).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].action, LegacyMigrationAction::Unmatched);
    assert!(unmatched.is_dir());
    assert!(already_new.is_dir());
    cleanup(&root);
}

/// 已知工作区为 verbatim 形态（workspaces 表 / canonicalize 产物）时，
/// 归属反推仍命中普通路径哈希的旧目录，且新键剥离 verbatim 前缀。
#[test]
fn renames_to_clean_key_when_known_workspace_is_verbatim() {
    let root = tmpdir("verbatim");
    // 历史目录由普通路径哈希产生（canonicalize 之前的形态）。
    let plain = r"C:\ws\demo-four";
    let legacy = legacy_name(plain);
    fs::create_dir_all(root.join("projects").join(&legacy)).unwrap();
    let verbatim = r"\\?\C:\ws\demo-four";

    let records = migrate_legacy_project_dirs(&root, &[verbatim.to_string()]).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].workspace.as_deref(), Some(plain));
    assert_eq!(
        records[0].action,
        LegacyMigrationAction::Renamed { to: "--C-ws-demo-four--".into() }
    );
    assert!(root.join("projects").join("--C-ws-demo-four--").is_dir());
    cleanup(&root);
}

#[test]
fn reruns_are_idempotent() {
    let root = tmpdir("idempotent");
    let ws = r"C:\ws\demo-three";
    fs::create_dir_all(root.join("projects").join(legacy_name(ws))).unwrap();

    let first = migrate_legacy_project_dirs(&root, &[ws.to_string()]).unwrap();
    assert_eq!(first.len(), 1);
    let second = migrate_legacy_project_dirs(&root, &[ws.to_string()]).unwrap();
    assert!(second.is_empty());
    assert!(root.join("projects").join(project_key(ws)).is_dir());
    cleanup(&root);
}
