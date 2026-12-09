//! 旧哈希 project id → dsh 式可读键 id 的一次性迁移。
//!
//! skill-learning 的项目锚定 id（`workspace_dir_id`）此前为
//! `<basename>-<fingerprint:08x>` 哈希格式，现与 transcript 一并切换为
//! dsh 兼容可读键。调用方（ava-server 启动装配）用已知工作区路径
//! 预先算出 `旧 id → 新 id` 映射，本模块据此做机械改写：
//!
//! 1. `projects/<旧 id>/` 目录重命名（目标已存在则跳过，避免覆盖）；
//! 2. `projects.json` 注册表中的 `projectId` 字段改写；
//! 3. 全根 `*.json` 中键名为 `projectId` / `project_id` 且值等于旧 id 的
//!    字符串值改写（instinct / observation 等存储）。
//!
//! 映射中不存在的 id 原样保留；重复执行幂等。

use std::collections::HashMap;
use std::path::Path;

/// 执行迁移，返回改写的目录数与 JSON 文件数 `(dirs, files)`。
pub fn migrate_legacy_project_ids(
    root_dir: Option<&Path>,
    mappings: &[(String, String)],
) -> std::io::Result<(usize, usize)> {
    if mappings.is_empty() {
        return Ok((0, 0));
    }
    let map: HashMap<&str, &str> = mappings
        .iter()
        .map(|(old, new)| (old.as_str(), new.as_str()))
        .collect();
    let root = match root_dir {
        Some(dir) => crate::observation::get_skill_learning_root(Some(
            &crate::observation::ObservationStoreOptions {
                root_dir: Some(dir.to_path_buf()),
                ..Default::default()
            },
        )),
        None => crate::observation::get_skill_learning_root(None),
    };
    if !root.exists() {
        return Ok((0, 0));
    }

    // 1) 目录重命名。
    let mut dirs = 0usize;
    let projects_root = root.join("projects");
    if let Ok(entries) = std::fs::read_dir(&projects_root) {
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let Some(new_name) = map.get(name.as_str()) else {
                continue;
            };
            let target = projects_root.join(new_name);
            if !target.exists()
                && std::fs::rename(entry.path(), &target).is_ok()
            {
                dirs += 1;
            }
        }
    }

    // 2) 全根 JSON 改写（projects.json + instinct/observation 存储）。
    let mut files = 0usize;
    rewrite_json_tree(&root, &map, &mut files)?;
    Ok((dirs, files))
}

/// 递归改写目录树内所有 JSON 文件中的项目 id 字段。
fn rewrite_json_tree(
    dir: &Path,
    map: &HashMap<&str, &str>,
    files: &mut usize,
) -> std::io::Result<()> {
    let entries = std::fs::read_dir(dir)?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rewrite_json_tree(&path, map, files)?;
        } else if path.extension().is_some_and(|ext| ext == "json")
            && rewrite_json_file(&path, map)?
        {
            *files += 1;
        }
    }
    Ok(())
}

/// 改写单个 JSON 文件；无变更返回 `false` 且不落盘。
fn rewrite_json_file(path: &Path, map: &HashMap<&str, &str>) -> std::io::Result<bool> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Ok(false);
    };
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Ok(false);
    };
    if !rewrite_value(&mut value, map) {
        return Ok(false);
    }
    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_string_pretty(&value)?;
    std::fs::write(&tmp, format!("{body}\n"))?;
    std::fs::rename(&tmp, path)?;
    Ok(true)
}

/// 就地改写对象中 `projectId` / `project_id` 字段的命中值；返回是否发生变更。
fn rewrite_value(value: &mut serde_json::Value, map: &HashMap<&str, &str>) -> bool {
    let mut changed = false;
    match value {
        serde_json::Value::Object(object) => {
            for (key, item) in object.iter_mut() {
                let is_project_id = key == "projectId" || key == "project_id";
                let mapped = if is_project_id {
                    item.as_str().and_then(|old| map.get(old).copied())
                } else {
                    None
                };
                if let Some(new_id) = mapped {
                    *item = serde_json::Value::String(new_id.to_string());
                    changed = true;
                    continue;
                }
                changed |= rewrite_value(item, map);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items.iter_mut() {
                changed |= rewrite_value(item, map);
            }
        }
        _ => {}
    }
    changed
}

#[cfg(test)]
#[path = "migration_tests.rs"]
mod tests;
