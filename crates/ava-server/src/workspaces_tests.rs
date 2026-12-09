//! `workspaces` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 覆盖重命名：生效并持久化、空白/超长校验、未知 id 报错。

use super::WorkspaceService;
use ava_harness::transcript::UserPartition;
use std::path::PathBuf;

/// 建独立临时目录，返回目录路径。
fn setup(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_workspaces_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 在临时数据目录下注册一个真实存在的临时工作空间，返回 (服务, 工作空间 id, 数据目录)。
fn registered_service(name: &str) -> (WorkspaceService, String, PathBuf) {
    let data_dir = setup(name);
    let ws_dir = data_dir.join("ws");
    let service = WorkspaceService::new(&data_dir);
    let info = service
        .register(&UserPartition::public(&data_dir), ws_dir.to_str().unwrap())
        .unwrap()
        .expect("新注册应返回 Some");
    (service, info.id, data_dir)
}

#[test]
fn rename_updates_name_and_persists() {
    let (service, id, dir) = registered_service("rename_ok");
    let partition = UserPartition::public(&dir);
    let info = service.rename(&partition, &id, "  我的项目  ").unwrap();
    assert_eq!(info.name, "我的项目");
    let listed = service
        .list(&partition)
        .into_iter()
        .find(|w| w.id == id)
        .unwrap();
    assert_eq!(listed.name, "我的项目");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rename_rejects_blank_and_overlong_names() {
    let (service, id, dir) = registered_service("rename_invalid");
    let partition = UserPartition::public(&dir);
    assert!(service.rename(&partition, &id, "   ").is_err());
    let overlong: String = std::iter::repeat("名").take(61).collect();
    assert!(service.rename(&partition, &id, &overlong).is_err());
    // 60 字符恰好允许（上限内边界）。
    let max: String = std::iter::repeat("名").take(60).collect();
    assert!(service.rename(&partition, &id, &max).is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rename_unknown_id_errors() {
    let (service, _id, dir) = registered_service("rename_unknown");
    let err = service
        .rename(&UserPartition::public(&dir), "nonexistent-id", "新名字")
        .unwrap_err();
    assert!(err.contains("未知工作空间"));
    let _ = std::fs::remove_dir_all(&dir);
}
