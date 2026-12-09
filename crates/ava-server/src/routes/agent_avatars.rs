//! 智能体头像上传与静态服务（`POST /v1/agents/avatars` / `GET /v1/agents/avatars/{name}`）。
//!
//! 前端把图片经 Canvas 压缩为正方形 WebP/JPEG 后 raw body 上传，服务端落盘到
//! `<data_dir>/avatars/<uuid>.<ext>`，返回以 `/v1/agents/avatars/` 为前缀的相对 URL；
//! 该 URL 直接写入 `AgentDef.avatar`，GET 端点提供静态读取（uuid 文件名不可变，长缓存）。
//! 预置头像（前端 `public/avatars/` 静态文件名）不经此端点。

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::SharedState;

/// 头像体积上限（2MB）：前端已压缩至 512x512，服务端仅作防御上限。
const MAX_AVATAR_BYTES: usize = 2 * 1024 * 1024;

/// 允许的图片扩展名 -> 响应 Content-Type。
const ALLOWED_TYPES: [(&str, &str); 4] = [
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("webp", "image/webp"),
];

#[derive(Deserialize)]
struct AvatarUploadQuery {
    ext: Option<String>,
}

#[derive(Serialize)]
struct AvatarUploaded {
    url: String,
}

/// POST /v1/agents/avatars?ext=<png|jpg|jpeg|webp>：raw body 头像上传。
async fn upload_avatar(
    State(state): State<SharedState>,
    Query(q): Query<AvatarUploadQuery>,
    body: Bytes,
) -> Result<Json<AvatarUploaded>, (StatusCode, String)> {
    let ext = q.ext.as_deref().unwrap_or("").trim().to_lowercase();
    content_type_for(&ext).ok_or((
        StatusCode::BAD_REQUEST,
        "仅支持 png / jpg / jpeg / webp 头像".to_string(),
    ))?;
    if body.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "头像数据为空".to_string()));
    }
    if body.len() > MAX_AVATAR_BYTES {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            "头像不能超过 2MB".to_string(),
        ));
    }

    let dir = state.data_dir().join("avatars");
    std::fs::create_dir_all(&dir)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let file_name = format!("{}.{}", uuid::Uuid::new_v4().simple(), ext);
    std::fs::write(dir.join(&file_name), &body)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(AvatarUploaded {
        url: format!("/v1/agents/avatars/{file_name}"),
    }))
}

/// GET /v1/agents/avatars/{name}：读取上传的头像文件（uuid 文件名，immutable 长缓存）。
async fn get_avatar(
    State(state): State<SharedState>,
    Path(name): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let (content_type, file_name) =
        parse_avatar_name(&name).ok_or((StatusCode::NOT_FOUND, "未知头像".to_string()))?;
    let path: PathBuf = state.data_dir().join("avatars").join(file_name);
    let bytes = std::fs::read(&path).map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    Ok((
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        bytes,
    ))
}

/// 扩展名 -> Content-Type（白名单）。
fn content_type_for(ext: &str) -> Option<&'static str> {
    ALLOWED_TYPES
        .iter()
        .find(|(e, _)| *e == ext)
        .map(|(_, t)| *t)
}

/// 校验头像文件名（`<uuid 十六进制/连字符>.<白名单扩展>`），返回 (Content-Type, 清洗后文件名)；
/// 拒绝任何路径分隔符与穿越（stem 仅允许 hex + '-'，`/`、`\`、`.` 自然被排除）。
fn parse_avatar_name(name: &str) -> Option<(&'static str, String)> {
    let (stem, ext) = name.rsplit_once('.')?;
    if stem.is_empty()
        || stem.len() > 36
        || !stem.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
    {
        return None;
    }
    let content_type = content_type_for(ext)?;
    Some((content_type, format!("{stem}.{ext}")))
}

/// 头像上传与读取端点路由。
pub fn router() -> Router<SharedState> {
    Router::new()
        .route("/v1/agents/avatars", post(upload_avatar))
        .route("/v1/agents/avatars/{name}", get(get_avatar))
        .layer(DefaultBodyLimit::max(MAX_AVATAR_BYTES))
}

#[cfg(test)]
#[path = "agent_avatars_tests.rs"]
mod tests;
