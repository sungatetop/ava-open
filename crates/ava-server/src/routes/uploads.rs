//! 附件上传端点（`POST /v1/uploads`）。
//!
//! web 模式（浏览器）无法提供本地文件路径；Tauri 模式为统一附件契约也走此接口：
//! 前端把选中的文件（Blob）上传，服务端落盘并返回绝对路径，该路径随会话消息作为
//! 附件 `path` 发送，`build_user_input` 直接从磁盘读取。文档类附件在组装期仅落
//! 引用（`file://<路径>`），内容由模型经文件读取工具按需获取（读取类工具不受
//! 工作区限制）；图片仍内联进多模态请求。
//!
//! 统一落点：数据目录下的 `uploads/`（`<AVA_HOME>/uploads/`，经
//! `ava_transcript::data_dir()` 解析）。数据目录不受系统缓存清理影响，附件与
//! 对话消息都持久可回溯；保留原始文件名，同名时追加 `-1`/`-2` 序号。
//! 传入 `workspace_path` 时改为落 `<workspace_path>/.upload/`（如团队工作空间
//! 附件目录），工作区路径须落在允许根目录集合内（复用 files 路由的白名单校验）。

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::SharedState;
use ava_server::middleware::Identity;

/// 上传体积上限（100MB），覆盖 axum 默认 2MB。
const MAX_UPLOAD_BYTES: usize = 100 * 1024 * 1024;

/// 工作区附件子目录：传入 `workspace_path` 时附件统一落该目录。
const WORKSPACE_UPLOAD_DIR: &str = ".upload";

#[derive(Serialize)]
struct UploadMeta {
    path: String,
    name: String,
    mime_type: String,
    size: u64,
}

#[derive(Deserialize)]
struct UploadQuery {
    name: Option<String>,
    #[serde(rename = "type")]
    mime_type: Option<String>,
    /// Tauri 本地文件直传：文档类附件不经 webview 读取/转发内容，仅告知本地
    /// 路径，由服务端复制进上传目录（前端 web 模式无本地路径，仍走 body）。
    src_path: Option<String>,
    /// 目标工作区（绝对路径）：传入时附件落 `<workspace_path>/.upload/`，
    /// 供团队等场景把附件放进成员可直接读取的工作空间；须在允许根目录集合内。
    workspace_path: Option<String>,
}

/// POST /v1/uploads?name=<文件名>&type=<MIME>[&workspace_path=<绝对路径>]：raw body 附件上传。
async fn upload_attachment(
    State(state): State<SharedState>,
    identity: Identity,
    Query(q): Query<UploadQuery>,
    body: Bytes,
) -> Result<Json<UploadMeta>, (StatusCode, String)> {
    let safe_name = sanitize_name(q.name.as_deref().unwrap_or(""))?;
    let mime_type = {
        let t = q.mime_type.as_deref().unwrap_or("").trim();
        if t.is_empty() {
            "application/octet-stream".to_string()
        } else {
            t.to_string()
        }
    };
    if body.is_empty()
        && q.src_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_none()
    {
        return Err((StatusCode::BAD_REQUEST, "empty upload body".to_string()));
    }

    // 落点：显式工作区（.upload/ 子目录，经白名单校验）或数据目录 uploads/。
    let ws_root = super::files::resolve_workspace_root(
        &state,
        identity.partition(),
        q.workspace_path.as_deref(),
    )
    .await?;
    let dir = ws_root.join(WORKSPACE_UPLOAD_DIR);
    let (path, size) = persist_upload(&dir, &safe_name, q.src_path.as_deref(), &body)?;

    Ok(Json(UploadMeta {
        path: path.to_string_lossy().into_owned(),
        // 落点可能因同名而带序号，回带真实落盘文件名供前端展示。
        name: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| safe_name.clone()),
        mime_type,
        size,
    }))
}

/// 落盘存储：`src_path` 存在时从本地路径复制（文档类直传，不经 webview 转发
/// 内容）；否则写入 raw body。返回 (落盘路径, 字节数)；缺源/空 body 为 400，
/// 其余 IO 失败为 500。
///
/// 统一保留原始文件名，同名已存在时追加 `-1`/`-2` 序号（不覆盖既有文件）。
fn persist_upload(
    dir: &Path,
    safe_name: &str,
    src_path: Option<&str>,
    body: &[u8],
) -> Result<(PathBuf, u64), (StatusCode, String)> {
    let bad = |msg: &str| (StatusCode::BAD_REQUEST, msg.to_string());
    let io = |e: std::io::Error| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    std::fs::create_dir_all(dir).map_err(io)?;
    let dest = unique_dest(dir, safe_name);
    let size = match src_path.map(str::trim).filter(|s| !s.is_empty()) {
        Some(src) => {
            let src = PathBuf::from(src);
            if !src.is_file() {
                return Err(bad(&format!("source file not found: {}", src.display())));
            }
            std::fs::copy(&src, &dest).map_err(io)?
        }
        None => {
            std::fs::write(&dest, body).map_err(io)?;
            body.len() as u64
        }
    };
    Ok((dest, size))
}

/// 工作区落点：保留原始文件名；同名已存在时按 `-1`/`-2`… 递增（不覆盖既有文件）。
fn unique_dest(dir: &Path, name: &str) -> PathBuf {
    let base = dir.join(name);
    if !base.exists() {
        return base;
    }
    let p = Path::new(name);
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| name.to_string());
    let ext = p
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    for n in 1..1000 {
        let cand = dir.join(format!("{stem}-{n}{ext}"));
        if !cand.exists() {
            return cand;
        }
    }
    dir.join(format!("{stem}-{}{ext}", uuid::Uuid::new_v4().simple()))
}

/// 上传数据目录：数据根目录下的 `uploads/`（`AVA_HOME` 或 `~/.ava-ai`，经
/// `ava_harness::transcript::data_dir()` 解析）。数据目录不受系统缓存清理影响，
/// 附件持久可回溯。供 `files::allowed_roots` 复用：附件以绝对路径随消息引用，
/// Canvas 预览与外部打开（open-with / reveal）端点须放行该目录。
pub(crate) fn uploads_data_dir() -> PathBuf {
    ava_server::utils::paths::data_dir().join("uploads")
}

/// 文件名清洗：取路径末段（兼容 `/` 与 `\`）、去控制字符并限长，拒绝空与目录穿越。
fn sanitize_name(raw: &str) -> Result<String, (StatusCode, String)> {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err((
            StatusCode::BAD_REQUEST,
            "invalid attachment name".to_string(),
        ));
    }
    Ok(trimmed.chars().take(120).collect())
}

/// 附件上传端点路由。
pub fn router() -> Router<SharedState> {
    Router::new()
        .route("/v1/uploads", post(upload_attachment))
        .layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES))
}

#[cfg(test)]
#[path = "uploads_tests.rs"]
mod tests;
