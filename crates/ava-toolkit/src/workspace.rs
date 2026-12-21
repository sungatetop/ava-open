//! Workspace 工作空间 — 工具操作的路径边界与授权根。
//!
//! 「workspace-scoped」路径安全：所有工具路径必须解析后落在
//! 某个授权根（root）内，否则拒绝（`path escapes the workspace`）。授权根集合可
//! 通过 `RequestDirectory` 工具动态扩展（用户授予新目录），故用内部可变性。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// 一次路径解析的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    /// 在授权根内，给出相对路径与绝对路径。
    Within { abs: PathBuf, rel: String },
    /// 逃逸工作空间。
    Escaped,
    /// 路径不存在或无法规范化。
    Invalid,
}

/// 工作空间：主根 + 可扩展的授权根集合。
#[derive(Debug, Clone)]
pub struct Workspace {
    /// 主工作根（canonical）。
    primary: PathBuf,
    /// 额外授权根（经 RequestDirectory 授予）。
    roots: Arc<Mutex<Vec<PathBuf>>>,
}

impl Workspace {
    pub fn new(primary: impl Into<PathBuf>) -> Self {
        let primary = canonicalize_or(primary.into());
        // OS 临时目录（`std::env::temp_dir()`）整体默认列为授权根：temp 就是
        // 「临时工作目录」，一次性脚本/探针/中间产物可能落在其任意子目录（含
        // 其它工具创建的、尚不存在的目录）。OS 沙箱 workspace-write 模式同样以
        // temp 根为第二写根，工具侧边界校验须与之同口径，否则写 temp 任意子目录
        // 都会被误判逃逸（`path escapes the workspace`）。先建目录再规范化：
        // `temp_dir()` 在受限账号/CI 下可能是 8.3 短名或软链，对不存在路径做
        // 规范化会保留字面短名，与真实落盘文件的规范化前缀不一致，会再次误判逃逸。
        let temp = std::env::temp_dir();
        let _ = std::fs::create_dir_all(&temp);
        let temp = canonicalize_or(temp);
        let mut roots = vec![primary.clone()];
        if temp != primary {
            roots.push(temp);
        }
        Self { primary, roots: Arc::new(Mutex::new(roots)) }
    }

    /// 主根。
    pub fn primary(&self) -> &Path {
        &self.primary
    }

    /// 所有授权根。
    pub fn roots(&self) -> Vec<PathBuf> {
        self.roots.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// 授予一个新根（幂等）。
    pub fn grant(&self, root: impl Into<PathBuf>) {
        let root = canonicalize_or(root.into());
        let mut roots = self.roots.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !roots.contains(&root) {
            roots.push(root);
        }
    }

    /// 无边界解析（读取类工具专用）：相对路径相对主根；绝对路径不再限定授权根
    /// ——上传附件统一落系统缓存目录（工作区之外），模型需按附件引用直接读取。
    /// 返回 (绝对路径, 展示路径)：展示路径在主根内时为相对形式（便于模型在
    /// 后续写操作中复用），否则为绝对路径本身。
    pub fn resolve_any(&self, path: &str) -> (PathBuf, String) {
        let raw = Path::new(path);
        let abs = canonicalize_or(
            if raw.is_absolute() { raw.to_path_buf() } else { self.primary.join(raw) },
        );
        let rel = strip_root(&abs, &self.primary).filter(|r| !is_escaped(r));
        let display = rel
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|| abs.to_string_lossy().into_owned());
        (abs, display)
    }

    /// 解析一个（相对或绝对）工具路径。
    ///
    /// 相对路径相对于主根解析；绝对路径必须落在某授权根内。返回 `Resolved`。
    pub fn resolve(&self, path: &str) -> Resolved {
        let raw = Path::new(path);
        let abs = if raw.is_absolute() {
            canonicalize_or(raw.to_path_buf())
        } else {
            canonicalize_or(self.primary.join(raw))
        };
        let roots = self.roots.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for root in roots.iter() {
            if let Some(rel) = strip_root(&abs, root) {
                if is_escaped(&rel) {
                    return Resolved::Escaped;
                }
                let rel = rel.to_string_lossy().replace('\\', "/");
                return Resolved::Within { abs, rel };
            }
        }
        Resolved::Escaped
    }
}

/// 判断相对路径是否逃逸（含 `..` / 绝对化）。
fn is_escaped(rel: &Path) -> bool {
    rel.components().any(|c| matches!(c, std::path::Component::ParentDir))
}

/// 从 `abs` 中剥离授权根前缀，返回相对路径；不在根内则返回 `None`。
///
/// Windows 路径大小写不敏感（LLM 回显的盘符 / 目录大小写可能与磁盘实际
/// 大小写不同），比较时忽略 ASCII 大小写；并要求切割点落在组件边界上，
/// 避免把 `Ava3x` 误判为 `Ava3` 的子路径。
fn strip_root(abs: &Path, root: &Path) -> Option<PathBuf> {
    let abs_s = abs.to_string_lossy();
    let root_s = root.to_string_lossy();
    #[cfg(windows)]
    let (a, r) = (
        abs_s.to_ascii_lowercase().replace('/', "\\"),
        root_s.to_ascii_lowercase().replace('/', "\\"),
    );
    #[cfg(not(windows))]
    let (a, r) = (abs_s.to_string(), root_s.to_string());
    if a.len() < r.len() || !a.starts_with(&r) {
        return None;
    }
    let rest = &a[r.len()..];
    // 前缀必须落在组件边界：完全相等、后随分隔符、或根本身以分隔符结尾。
    if !rest.is_empty() && !rest.starts_with('\\') && !rest.starts_with('/') && !r.ends_with('\\') {
        return None;
    }
    // 折叠大小写 / 统一分隔符均不改变长度，可用折叠后的偏移回切原始字符串，
    // 保留原大小写供后续 IO 使用。
    let rel = &abs_s[abs_s.len() - (a.len() - r.len())..];
    Some(PathBuf::from(rel.trim_start_matches(['\\', '/'])))
}

/// 规范化路径；失败则退回原路径（绝对化）。
///
/// 注意：`std::fs::canonicalize` 在 Windows 上返回带 `\\?\` verbatim 前缀的
/// 路径，而「尚不存在」的目标无法 canonicalize、会回退为无前缀的原始路径。
/// 两种形式若不归一化，`strip_prefix` 会因前缀不一致误判逃逸（如 WriteFile
/// 创建新文件报 `path escapes the workspace`），故统一去除 verbatim 前缀。
pub(crate) fn canonicalize_or(p: PathBuf) -> PathBuf {
    let canonical = p.canonicalize().unwrap_or_else(|_| {
        if p.is_absolute() {
            p
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(&p))
                .unwrap_or(p)
        }
    });
    trim_verbatim(canonical)
}

/// 去除 Windows verbatim 前缀：`\\?\UNC\server\share` → `\\server\share`，
/// `\\?\C:\...` → `C:\...`；其他平台原样返回。
fn trim_verbatim(p: PathBuf) -> PathBuf {
    let s = p.as_os_str().to_string_lossy();
    let stripped = match s.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => match s.strip_prefix(r"\\?\") {
            Some(rest) => rest.to_string(),
            None => return p,
        },
    };
    PathBuf::from(stripped)
}

#[cfg(test)]
#[path = "workspace_tests.rs"]
mod tests;
