//! 内置资源初始化。
//!
//! 职责：把随程序分发的**内置技能 / 插件**从只读资源目录（`<src-tauri>/resources`）
//! 复制到**用户数据目录**（`<data_dir>/skills`、`<data_dir>/plugins`），使各业务
//! 模块按约定目录直接读写。**首次播种后不覆盖**——用户数据目录下的资源即视为
//! 内置 + 用户自有的统一集合，保留用户对内置资源的本地修改。
//!
//! 角色边界：
//! - 本模块是**唯一**负责资源供给的地方，不含业务逻辑。
//! - `resources/` 目录是只读分发源，随包分发，业务模块运行期不直接访问。
//! - `ava-server` 及 `ava-skills` / `ava-plugin` crate 只按约定目录读写数据。
//!
//! 数据目录统一经 `ava_harness::transcript::data_dir()` 解析（`AVA_HOME` 或 `~/.ava-ai`），
//! 与 ava-server / ava-cli 保持一致。

use std::fs;
use std::path::{Path, PathBuf};

#[cfg(not(debug_assertions))]
use tauri::Manager;

/// 内置资源根目录（只读分发源）。
///
/// - 开发态：`<src-tauri>/resources`（仓库内权威源，随代码维护）。
/// - 打包态：Tauri 资源目录下的 `resources/`（与 `tauri.conf.json` 的
///   `bundle.resources` 映射目标一致）。
fn resources_root(app: &tauri::App) -> PathBuf {
    #[cfg(debug_assertions)]
    {
        let _ = app;
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources")
    }
    #[cfg(not(debug_assertions))]
    {
        app.path().resource_dir().unwrap_or_default().join("resources")
    }
}

/// 把内置技能 / 插件播种到用户数据目录。应用启动时调用一次。
///
/// 幂等且保留用户修改：仅在目标不存在（首次播种）时复制，已存在则跳过，
/// 不覆盖用户对内置技能/插件的本地修改。
pub fn seed_builtin(app: &tauri::App) {
    let root = resources_root(app);
    let data_dir = ava_harness::transcript::data_dir();
    seed_entries(
        &root.join("builtin_skills"),
        &data_dir.join("skills"),
        "SKILL.md",
    );
    seed_entries(
        &root.join("builtin_plugins"),
        &data_dir.join("plugins"),
        "plugin.json",
    );
}

/// 通用播种：遍历 `src` 下每个含 `marker` 文件的子目录，覆盖复制到 `dest_root`。
fn seed_entries(src: &Path, dest_root: &Path, marker: &str) {
    if !src.is_dir() {
        return;
    }
    let _ = fs::create_dir_all(dest_root);
    let entries = match fs::read_dir(src) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() || !path.join(marker).is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let dest = dest_root.join(name);
        // 保留用户修改：仅当目标不存在（首次播种）时复制；已存在则跳过，不覆盖
        // 用户对内置技能/插件的本地修改（对齐 agents.rs 首次 seed 的保留语义）。
        if dest.exists() {
            continue;
        }
        let _ = copy_dir(&path, &dest);
    }
}

/// 递归复制目录（保留目录结构）。
fn copy_dir(src: &Path, dest: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dest.join(entry.file_name());
        if from.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}
