//! `tools` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serial_test::serial;

/// 测试执行 helper：以原生契约调用工具，返回 details（错误归一为 message 字符串）。
async fn run(tool: &dyn AgentTool, args: Value) -> Result<Value, String> {
    let call = ToolCall {
        id: "t".into(),
        name: tool.definition().name,
        arguments: args,
    };
    tool.execute(
        &call,
        &CancellationToken::new(),
        Arc::new(|_| {}) as ToolProgressFn,
    )
    .await
    .map(|r| r.details)
    .map_err(|f| f.message)
}

fn tmp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_plugin_tools_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_square_plugin(dir: &std::path::Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("plugin.json"),
        r#"{"name":"square-plugin","version":"1.2.0","description":"A square plugin","id":"com.ava.square-plugin"}"#,
    )
    .unwrap();
}

fn setup(
    case: &str,
) -> (
    std::path::PathBuf,
    Arc<PluginManager>,
    Arc<SkillsManager>,
    Arc<InstallPluginTool>,
    Arc<ListAvailablePluginsTool>,
) {
    let root = tmp(case);
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    write_square_plugin(&root.join("square").join("square-plugin"));
    // 广场数据源 = 全局数据目录本身（list_builtin 扫描 `<data_dir>/plugins`）。
    let plugins = Arc::new(PluginManager::new(&root.join("plugins_data"), &ws));
    // 把广场副本放进全局插件目录（<data_dir>/plugins），与 ava-app 播种行为一致。
    std::fs::create_dir_all(root.join("plugins_data").join("plugins")).unwrap();
    copy_dir(
        &root.join("square").join("square-plugin"),
        &root
            .join("plugins_data")
            .join("plugins")
            .join("square-plugin"),
    );
    let skills = Arc::new(SkillsManager::new(&root.join("plugins_data"), &ws));
    let install = Arc::new(InstallPluginTool::new(
        Arc::clone(&plugins),
        Arc::clone(&skills),
    ));
    let list = Arc::new(ListAvailablePluginsTool::new(Arc::clone(&plugins)));
    (root, plugins, skills, install, list)
}

fn copy_dir(src: &std::path::Path, dest: &std::path::Path) {
    std::fs::create_dir_all(dest).unwrap();
    for entry in std::fs::read_dir(src).unwrap().flatten() {
        let from = entry.path();
        let to = dest.join(entry.file_name());
        if from.is_dir() {
            copy_dir(&from, &to);
        } else {
            std::fs::copy(&from, &to).unwrap();
        }
    }
}

#[tokio::test]
#[serial]
async fn list_available_plugins_marks_install_state() {
    let (root, _plugins, _skills, _install, list) = setup("list");
    let out = run(list.as_ref(), json!({})).await.unwrap();
    let entry = out["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "square-plugin")
        .unwrap()
        .clone();
    assert_eq!(entry["installed"], false);
    assert_eq!(entry["enabled"], false);
    assert_eq!(entry["version"], "1.2.0");

    // 安装后：installed/enabled 均为 true。
    let (_root2, plugins, _s, install, list) = setup("list2");
    let _ = plugins; // 闭包借用整理
    run(install.as_ref(), json!({ "name": "square-plugin" }))
        .await
        .unwrap();
    let out = run(list.as_ref(), json!({})).await.unwrap();
    let entry = out["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "square-plugin")
        .unwrap()
        .clone();
    assert_eq!(entry["installed"], true);
    assert_eq!(entry["enabled"], true);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
#[serial]
async fn install_plugin_enables_and_syncs_skills() {
    let (root, _plugins, _skills, install, _list) = setup("install");
    let out = run(
        install.as_ref(),
        json!({ "name": "square-plugin", "scope": "global" }),
    )
    .await
    .unwrap();
    assert_eq!(out["success"], true);
    assert_eq!(out["enabled"], true);
    assert_eq!(out["id"], "com.ava.square-plugin");

    // 重复安装报错（以 JSON error 返回，不 panic）。
    let out = run(install.as_ref(), json!({ "name": "square-plugin" }))
        .await
        .unwrap();
    assert!(out["error"].as_str().is_some());

    // 未知插件报错。
    let out = run(install.as_ref(), json!({ "name": "nope" }))
        .await
        .unwrap();
    assert!(out["error"].as_str().unwrap().contains("not found"));
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
#[serial]
async fn install_plugin_requires_name() {
    let (root, _p, _s, install, _l) = setup("require_name");
    let out = run(install.as_ref(), json!({})).await;
    assert!(out.is_err());
    let _ = std::fs::remove_dir_all(&root);
}
