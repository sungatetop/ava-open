//! `quick_commands` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serial_test::serial;

/// 独立临时数据目录（测试结束清理），避免污染真实数据目录。
fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_quick_commands_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn input(name: &str, title: &str, template: &str) -> QuickCommandInput {
    QuickCommandInput {
        name: name.to_string(),
        title: title.to_string(),
        description: String::new(),
        template: template.to_string(),
        enabled: true,
        sort_order: 0,
    }
}

#[test]
#[serial]
fn seeds_builtin_templates_on_first_open() {
    let dir = temp_dir("seed");
    let mgr = QuickCommandManager::new(&dir);
    let list = mgr.list();
    assert_eq!(list.len(), BUILTIN_SEEDS.len());
    assert!(list.iter().all(|c| c.enabled));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn create_update_delete_roundtrip() {
    let dir = temp_dir("crud");
    let mgr = QuickCommandManager::new(&dir);
    let before = mgr.list().len();

    let created = mgr
        .create(input("/Custom_One", "自定义", "请处理：\n\n{+}"))
        .expect("创建应成功");
    // 触发词归一化：去前导斜杠 + 转小写。
    assert_eq!(created.name, "custom_one");
    assert_eq!(mgr.list().len(), before + 1);

    let updated = mgr
        .update(
            &created.id,
            input("custom_one", "自定义改", "请重新处理：{+}"),
        )
        .expect("更新应成功");
    assert_eq!(updated.title, "自定义改");
    assert_eq!(updated.name, "custom_one");

    assert!(mgr.delete(&created.id).expect("删除应成功"));
    assert_eq!(mgr.list().len(), before);
    assert!(!mgr.delete(&created.id).expect("重复删除应成功返回 false"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn rejects_reserved_and_duplicate_names() {
    let dir = temp_dir("validate");
    let mgr = QuickCommandManager::new(&dir);

    for reserved in [
        "goal",
        "/GOAL",
        "goal-autoresearch",
        "swarm",
        "plan",
        "compact",
    ] {
        assert!(
            mgr.create(input(reserved, "冲突", "模板 {+}")).is_err(),
            "保留名应被拒绝: {reserved}"
        );
    }

    // 内置种子已占用 minutes；同名（大小写/前导斜杠差异）同样拒绝。
    assert!(mgr.create(input("/Minutes", "重复", "模板 {+}")).is_err());
    assert!(mgr.create(input("中文", "非法字符", "模板 {+}")).is_err());
    assert!(mgr.create(input("ok_name", "", "模板 {+}")).is_err());
    assert!(mgr.create(input("ok_name", "空模板", "   ")).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}
