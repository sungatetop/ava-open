//! 工作区路径解析工具（只做路径解析与安全校验，不做业务 IO）。
//!
//! 从 `main.rs` 抽出，供文件系统 / 终端 / Git 等端点复用。

use std::path::{Path, PathBuf};

use axum::http::StatusCode;

/// 将用户提供的相对路径安全地解析到 `workspace_root` 之下。
///
/// 返回规范化后的绝对路径；若路径逃逸出工作区（如包含 `..` 或为绝对路径）则返回 Err。
/// 去除 Windows 上 `canonicalize` 返回的 `\\?\` 扩展长度路径前缀，
/// 使路径可与普通绝对路径（如 `AVA_WORKSPACE_ROOT`）正确比较。
pub fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

/// 对根目录与目标路径做统一规范化后，判断目标是否位于根目录之下。
pub fn path_within(root: &Path, candidate: &Path) -> bool {
    let root_norm =
        strip_verbatim_prefix(root.canonicalize().unwrap_or_else(|_| root.to_path_buf()));
    let cand_norm = strip_verbatim_prefix(
        candidate
            .canonicalize()
            .unwrap_or_else(|_| candidate.to_path_buf()),
    );
    cand_norm.starts_with(&root_norm)
}

/// 将相对路径安全解析到 `root` 之下（拒绝绝对路径、`..` 穿越与符号链接逃逸）。
pub fn resolve_workspace_path(root: &Path, rel: &str) -> Result<PathBuf, (StatusCode, String)> {
    if rel.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "path is required".to_string()));
    }
    let candidate = Path::new(rel);
    if candidate.is_absolute() {
        return Err((
            StatusCode::BAD_REQUEST,
            "absolute path not allowed".to_string(),
        ));
    }
    // 拒绝任何 `..` 组件，杜绝目录穿越。
    for comp in candidate.components() {
        if let std::path::Component::ParentDir = comp {
            return Err((
                StatusCode::BAD_REQUEST,
                "path escapes workspace root".to_string(),
            ));
        }
    }
    let joined = root.join(candidate);
    // 规范化后再校验仍未逃逸出工作区根目录（已存在路径 canonicalize 会解析符号链接）。
    let normalized = strip_verbatim_prefix(joined.canonicalize().unwrap_or(joined));
    if !path_within(root, &normalized) {
        return Err((
            StatusCode::BAD_REQUEST,
            "path escapes workspace root".to_string(),
        ));
    }
    Ok(normalized)
}

/// 校验目录路径位于工作区内（用于 list），并确保存在。
pub fn resolve_workspace_dir(root: &Path, rel: &str) -> Result<PathBuf, (StatusCode, String)> {
    let path = resolve_workspace_path(root, rel)?;
    if !path.is_dir() {
        return Err((StatusCode::BAD_REQUEST, format!("not a directory: {rel}")));
    }
    Ok(path)
}

/// 归一化用于比较的路径：canonicalize 后去除 `\\?\` 前缀；Windows 下统一
/// 分隔符并忽略大小写。canonicalize 同时把 8.3 短文件名（如 `RUNNER~1`）
/// 展开为长名，避免注册根与已存在目标的规范形态不一致导致漏判。
fn normalize_for_compare(path: &Path) -> PathBuf {
    let canonical =
        strip_verbatim_prefix(path.canonicalize().unwrap_or_else(|_| path.to_path_buf()));
    let s = canonical.to_string_lossy().to_string();
    if cfg!(windows) {
        PathBuf::from(s.replace('/', "\\").to_lowercase())
    } else {
        PathBuf::from(s)
    }
}

/// 绝对路径白名单解析：目标必须落在 `roots` 中某个根之下（规范化比较，防目录穿越）。
///
/// 供文件 API 放行工具结果中的绝对路径（如生成图片的 `local_path`）——只放行
/// 已注册工作区 / 会话绑定工作区 / 团队工作空间之下的路径，其余一律拒绝。
/// 已存在的路径经 `canonicalize` 解析符号链接后再校验；不存在的路径（write/mkdir）
/// 按字面归一化比较。返回去除 `\\?\` 前缀的绝对路径。
pub fn resolve_allowed_absolute(
    roots: &[PathBuf],
    target: &str,
) -> Result<PathBuf, (StatusCode, String)> {
    let cand = Path::new(target);
    if !cand.is_absolute() {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("not an absolute path: {target}"),
        ));
    }
    // 拒绝 `..` 组件：不存在路径无法 canonicalize 折叠 `..`，字面比较会漏判穿越。
    if cand
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "path escapes workspace root".to_string(),
        ));
    }
    // 已存在路径 canonicalize 展开短名/符号链接；不存在路径按字面归一化比较
    // （`/`→`\`、忽略大小写由 normalize_for_compare 统一处理）。
    let cand_norm = normalize_for_compare(cand);
    let allowed = roots
        .iter()
        .any(|root| cand_norm.starts_with(normalize_for_compare(root)));
    if !allowed {
        return Err((
            StatusCode::FORBIDDEN,
            format!("path outside allowed workspaces: {target}"),
        ));
    }
    Ok(strip_verbatim_prefix(
        cand.canonicalize().unwrap_or_else(|_| cand.to_path_buf()),
    ))
}

/// 只读预览的绝对路径解析：白名单命中按 `resolve_allowed_absolute` 解析；
/// 白名单之外仍放行（拒绝 `..` 组件）。
///
/// 工具产物可落在任意绝对路径（如 blender 渲染到系统临时目录），读/预览对齐
/// ava-toolkit 工具「绝对路径不绑定工作空间」的既有语义；HTTP 层由 token 鉴权，
/// 且调用方须为已存在的文件。写入 / 删除 / 重命名类端点不受此放宽影响，
/// 仍须走 `resolve_allowed_absolute` 白名单沙箱。
pub fn resolve_readonly_absolute(
    roots: &[PathBuf],
    target: &str,
) -> Result<PathBuf, (StatusCode, String)> {
    let cand = Path::new(target);
    if !cand.is_absolute() {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("not an absolute path: {target}"),
        ));
    }
    if cand
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "path escapes workspace root".to_string(),
        ));
    }
    match resolve_allowed_absolute(roots, target) {
        Ok(path) => Ok(path),
        // 白名单外（FORBIDDEN）→ 只读放行；canonicalize 展开 8.3 短名（如 CI 上
        // temp_dir 的 RUNNER~1）与符号链接，与白名单命中分支的返回形态一致；
        // 竞态删除导致 canonicalize 失败时按字面返回。其余错误原样返回。
        Err((StatusCode::FORBIDDEN, _)) => Ok(strip_verbatim_prefix(
            cand.canonicalize().unwrap_or_else(|_| cand.to_path_buf()),
        )),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
#[path = "workspace_tests.rs"]
mod tests;
