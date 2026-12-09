//! 集中式路径管理。
//!
//! 职责：**只做路径解析，不做任何 IO**。统一提供：
//! - 用户数据目录解析（对齐 `ava-transcript`：`AVA_HOME` 或 `~/.ava-ai`）。
//! - 业务模块约定目录（skills / plugins）解析。
//!
//! 角色边界：`resources/` 是随程序分发的**只读分发源**，由 ava-app 在启动时复制到
//! 用户数据目录；本模块（及 server 业务模块）只按约定目录读写，不直接访问资源目录。

use std::path::{Path, PathBuf};

/// 全局技能目录名（`<data_dir>/skills`）。
pub const SKILLS_DIR_NAME: &str = "skills";
/// 全局插件目录名（`<data_dir>/plugins`）。
pub const PLUGINS_DIR_NAME: &str = "plugins";

/// 用户数据根目录（对齐 ava-transcript：`AVA_HOME` 或 `~/.ava-ai`）。
pub fn data_dir() -> PathBuf {
    ava_harness::transcript::data_dir()
}

/// 全局技能目录：`<data_dir>/skills`。
pub fn skills_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(SKILLS_DIR_NAME)
}

/// 全局插件目录：`<data_dir>/plugins`。
pub fn plugins_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(PLUGINS_DIR_NAME)
}
