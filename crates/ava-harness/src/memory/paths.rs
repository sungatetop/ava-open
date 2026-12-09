//! 记忆目录解析与路径安全。
//!
//! 路径解析优先级 + 多层安全校验。

use std::path::{Component, Path, PathBuf};

use crate::transcript::partition::UserPartition;
use crate::transcript::project_dir_for;

use crate::memory::{MemoryError, Result};

/// 记忆目录环境变量（全路径覆盖）。
pub const MEMORY_PATH_OVERRIDE_ENV: &str = "AVA_MEMORY_PATH_OVERRIDE";

/// 记忆路径对象。
#[derive(Debug, Clone)]
pub struct MemoryPaths {
    /// 记忆根目录（`<data_dir>/projects/<project-dir>/memory/`）。
    pub root: PathBuf,
}

impl MemoryPaths {
    /// 解析记忆根目录。
    ///
    /// 优先级：
    /// 1. `AVA_MEMORY_PATH_OVERRIDE` 环境变量（全路径覆盖）。
    /// 2. 显式 `override_dir`（宿主注入，排除项目级配置防恶意重定向）。
    /// 3. 默认：`data_dir/projects/<project-dir>/memory/`。
    ///
    /// 过渡形态（进程级解析，P6 已收口）：委托 [`Self::resolve_in`]。
    #[deprecated(
        note = "P6 去进程级全局化：请改用 MemoryPaths::resolve_in(&UserPartition, ..)"
    )]
    #[allow(deprecated)]
    pub fn resolve(
        data_dir: &Path,
        workspace_root: &Path,
        override_dir: Option<&Path>,
    ) -> Result<Self> {
        // 过渡形态（已废弃）：委托 [`Self::resolve_in`]（调用瞬间读进程级当前用户）。
        Self::resolve_in(&UserPartition::from_current(data_dir), workspace_root, override_dir)
    }

    /// 显式分区构造（去进程级化目标形态）：默认分支由 `partition` 派生。
    ///
    /// 优先级同 [`Self::resolve`]。
    pub fn resolve_in(
        partition: &UserPartition,
        workspace_root: &Path,
        override_dir: Option<&Path>,
    ) -> Result<Self> {
        // 1. 环境变量覆盖。
        if let Ok(dir) = std::env::var(MEMORY_PATH_OVERRIDE_ENV) {
            if !dir.trim().is_empty() {
                let p = PathBuf::from(dir);
                validate_memory_path(&p)?;
                return Ok(Self { root: p });
            }
        }
        // 2. 显式配置覆盖。
        if let Some(dir) = override_dir {
            let p = dir.to_path_buf();
            validate_memory_path(&p)?;
            return Ok(Self { root: p });
        }
        // 3. 默认：`<分区>/projects/<project-dir>/memory/`（与会话存储同一解析）。
        let project_dir = project_dir_for(workspace_root);
        let root = partition.projects().join(project_dir).join("memory");
        Ok(Self { root })
    }

    /// 解析全局（系统级）记忆根目录：`<分区>/memory/`。
    ///
    /// 全局记忆属用户私有数据：登录时落 `users/<uid>/memory/`（跨工作区共享、
    /// 按用户隔离），未登录回退公共根 `<data_dir>/memory/`（ava-cli 兼容）。
    /// 格式与有界语义（MEMORY.md 索引 / 截断）与项目级完全一致。
    /// `AVA_MEMORY_PATH_OVERRIDE` 不适用于全局库——该覆盖专用于项目级库的
    /// 测试与特殊部署。
    /// 过渡形态（进程级解析，P6 已收口）：委托 [`Self::global_in`]。
    #[deprecated(
        note = "P6 去进程级全局化：请改用 MemoryPaths::global_in(&UserPartition)"
    )]
    #[allow(deprecated)]
    pub fn global(data_dir: &Path) -> Result<Self> {
        // 过渡形态（已废弃）：委托 [`Self::global_in`]（调用瞬间读进程级当前用户）。
        Self::global_in(&UserPartition::from_current(data_dir))
    }

    /// 显式分区构造的全局（系统级）记忆根目录：`<partition-root>/memory/`。
    ///
    /// 语义同 [`Self::global`]：全局记忆属用户私有数据，跨工作区共享、按用户
    /// 隔离；`AVA_MEMORY_PATH_OVERRIDE` 不适用于全局库。
    pub fn global_in(partition: &UserPartition) -> Result<Self> {
        let root = partition.root().join("memory");
        validate_memory_path(&root)?;
        Ok(Self { root })
    }

    /// 索引文件路径（`root/MEMORY.md`）。
    pub fn entrypoint(&self) -> PathBuf {
        self.root.join(crate::memory::ENTRYPOINT_NAME)
    }

    /// 规范化前缀检查：`p` 是否位于记忆根目录内。
    ///
    /// 记忆文件名由 `slug_filename` 派生（无 `..`、无 symlink 段），故此处做
    /// **词法绝对路径**前缀比较即可。不用 `canonicalize`——Windows 上它会给路径加
    /// `\\?\` 前缀，导致与未 canonicalize 的目标路径 `starts_with` 比较失败，
    /// 且根目录在首次写入前尚不存在。
    pub fn is_within(&self, p: &Path) -> bool {
        let root_abs = absolutize(&self.root);
        let target_abs = absolutize(p);
        target_abs.starts_with(&root_abs)
    }
}

/// 绝对化路径（不解析 symlink）；相对路径基于当前目录。
fn absolutize(p: &Path) -> PathBuf {
    if p.is_absolute() {
        return p.to_path_buf();
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(p))
        .unwrap_or_else(|_| p.to_path_buf())
}

/// 校验记忆路径是合法的绝对路径。
///
/// 拒绝：相对路径、根/近根路径、Windows 盘符根、UNC、空字节。
pub fn validate_memory_path(p: &Path) -> Result<()> {
    let s = p.to_string_lossy();
    if s.contains('\0') {
        return Err(MemoryError::InvalidPath("contains NUL byte".into()));
    }
    if !p.is_absolute() {
        return Err(MemoryError::InvalidPath(format!("not absolute: {s}")));
    }
    // Windows 盘符根（C:\）与 UNC（\\server\share）—— 保守拒绝。
    #[cfg(windows)]
    {
        let lower = s.to_ascii_lowercase();
        if lower.len() == 3 && lower.as_bytes()[1] == b':' && lower.ends_with('\\') {
            return Err(MemoryError::InvalidPath(format!("drive root: {s}")));
        }
        if lower.starts_with("\\\\") {
            return Err(MemoryError::InvalidPath(format!("unc path: {s}")));
        }
    }
    // 拒绝 ParentDir 遍历。
    for c in p.components() {
        if matches!(c, Component::ParentDir) {
            return Err(MemoryError::InvalidPath(format!("parent traversal: {s}")));
        }
    }
    Ok(())
}

/// 由记忆名派生安全文件名（slug 化，防路径穿越）。
///
/// 去除首尾连字符：中文等非 ASCII 字符被剔除后可能仅剩分隔符残留
/// （如 `"Ava 图片分析最佳实践"` → `"ava-"`）；全部无效时回退 `"memory"`。
pub fn slug_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        } else if ch == ' ' {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "memory".into()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
#[path = "paths_tests.rs"]
mod tests;
