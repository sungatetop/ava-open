//! 文件系统 / 浏览器 / 终端 / Git 端点。

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::{Json, Router};
use base64::Engine as _;
use serde_json::{json, Value};

use ava_server::utils::workspace::{
    resolve_allowed_absolute, resolve_readonly_absolute, resolve_workspace_path,
};

use crate::SharedState;
use ava_server::middleware::Identity;

/// 文件访问的允许根目录集合：已注册工作区 + 会话绑定工作区 + 活动工作区下的团队工作空间。
pub(crate) async fn allowed_roots(
    state: &SharedState,
    partition: &ava_harness::transcript::UserPartition,
) -> Vec<std::path::PathBuf> {
    let mut roots: Vec<std::path::PathBuf> = state
        .workspaces
        .list(partition)
        .into_iter()
        .map(|w| std::path::PathBuf::from(w.path))
        .collect();
    roots.extend(
        state
            .sessions
            .list(partition)
            .await
            .into_iter()
            .map(|s| std::path::PathBuf::from(s.workspace_path)),
    );
    let active_ws = state
        .active_workspace()
        .await
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| state.workspace_root.clone());
    if let Ok(teams) = state.agent_teams.list(partition, &active_ws) {
        for team in teams {
            roots.push(
                state
                    .agent_teams
                    .workspace_path(partition, &active_ws, &team.team_id),
            );
        }
    }
    // 群资源镜像目录（数据目录下 group-files/）：Canvas 群资源工作区以此为 workspace_path。
    roots.push(ava_server::group_workspace::mirror_root());
    // 全局生成资产目录（<workspace_root>/.ava/assets/generated）：未绑定工作空间的
    // 创作任务结果保存于此，Canvas 预览须经 files API 读取。
    roots.push(ava_server::creative::global_generated_assets_dir(
        &state.workspace_root,
    ));
    // 附件上传目录（数据目录 uploads/）：附件以绝对路径随消息引用，
    // Canvas 预览 / 外部打开（open-with / reveal）按绝对路径访问附件时放行。
    roots.push(super::uploads::uploads_data_dir());
    // ComfyUI 执行产物归档目录（<data_dir>/comfy/artifacts）：设置页「运行测试」
    // 预览产物图片须经 files API 读取（设计 §6.3）。
    roots.push(state.comfy.artifacts_dir());
    roots
}

/// 解析可选的 `workspace_path`（绝对路径）作为工作区根，缺省回退到 `workspace_root`。
/// 显式传入的根必须落在允许根目录集合（`allowed_roots`）之内（防止任意路径访问）。
pub(crate) async fn resolve_workspace_root(
    state: &SharedState,
    partition: &ava_harness::transcript::UserPartition,
    workspace_path: Option<&str>,
) -> Result<std::path::PathBuf, (StatusCode, String)> {
    let Some(wp) = workspace_path.filter(|s| !s.trim().is_empty()) else {
        return Ok(state.workspace_root.clone());
    };
    if !std::path::Path::new(wp).is_absolute() {
        return Err((
            StatusCode::BAD_REQUEST,
            "workspace_path must be absolute".to_string(),
        ));
    }
    if !std::path::Path::new(wp).is_dir() {
        return Err((StatusCode::BAD_REQUEST, format!("not a directory: {wp}")));
    }
    resolve_allowed_absolute(&allowed_roots(state, partition).await, wp)
}

/// 解析 files 端点的目标路径：相对路径锚定工作区根（既有沙箱语义）；
/// 绝对路径须落在允许根目录集合（注册工作区 / 会话工作区 / 团队工作空间）之下——
/// 放行工具结果中的绝对路径（如生成图片的 `local_path`），其余拒绝。
pub(crate) async fn resolve_target(
    state: &SharedState,
    partition: &ava_harness::transcript::UserPartition,
    path: &str,
    workspace_path: Option<&str>,
) -> Result<std::path::PathBuf, (StatusCode, String)> {
    if std::path::Path::new(path).is_absolute() {
        resolve_allowed_absolute(&allowed_roots(state, partition).await, path)
    } else {
        let root = resolve_workspace_root(state, partition, workspace_path).await?;
        resolve_workspace_path(&root, path)
    }
}

/// 只读预览端点（read / base64）的路径解析：相对路径同 `resolve_target`；
/// 绝对路径在白名单之外时仍放行（工具产物可落在任意绝对路径，如 blender
/// 渲染到系统临时目录）。写 / 删 / 改端点不受此放宽影响，仍走白名单沙箱。
async fn resolve_target_preview(
    state: &SharedState,
    partition: &ava_harness::transcript::UserPartition,
    path: &str,
    workspace_path: Option<&str>,
) -> Result<std::path::PathBuf, (StatusCode, String)> {
    if std::path::Path::new(path).is_absolute() {
        resolve_readonly_absolute(&allowed_roots(state, partition).await, path)
    } else {
        let root = resolve_workspace_root(state, partition, workspace_path).await?;
        resolve_workspace_path(&root, path)
    }
}

/// 群资源镜像写透操作类型。
enum GroupPush {
    /// 文件写入（上传至 square）。
    Write,
    /// 新建目录（逐段建目）。
    Mkdir,
    /// 删除文件/目录。
    Delete,
}

/// 群资源镜像写透：若目标路径落在群镜像（`.ava-group-files/<gid>/`）内，
/// 执行对应推送回传 square（尽力而为，失败仅记录告警，下次同步以 square 为准）。
async fn maybe_group_push(state: &SharedState, abs: &std::path::Path, op: GroupPush) {
    let Some(chat) = state.group_chat.as_ref() else {
        return;
    };
    let Some((group_id, rel)) = ava_server::group_workspace::split_mirror_path(abs) else {
        return;
    };
    let result = match op {
        GroupPush::Write => ava_server::group_workspace::push_write(chat, &group_id, &rel).await,
        GroupPush::Mkdir => ava_server::group_workspace::push_mkdir(chat, &group_id, &rel).await,
        GroupPush::Delete => ava_server::group_workspace::push_delete(chat, &group_id, &rel).await,
    };
    if let Err(e) = result {
        tracing::warn!(group_id = %group_id, rel = %rel, "group workspace push: {e}");
    }
}

/// 目录列举时排除的条目名（对齐 VS Code 默认 `files.exclude`：VCS 内部目录与
/// 系统元数据文件；其余点开头目录如 `.github`/`.vscode` 默认保留可见）。
/// 与 `files_search.rs` 的搜索排除集保持一致。
const EXCLUDED_LISTING_ENTRIES: [&str; 6] =
    [".git", ".svn", ".hg", "CVS", ".DS_Store", "Thumbs.db"];

/// GET /v1/files/list?path=... 列出目录下文件。
async fn files_list(
    State(state): State<SharedState>,
    identity: Identity,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let rel = q.get("path").map(std::string::String::as_str).unwrap_or("");
    let dir = resolve_target(
        &state,
        identity.partition(),
        rel,
        q.get("workspace_path").map(std::string::String::as_str),
    )
    .await?;
    if !dir.is_dir() {
        return Err((StatusCode::BAD_REQUEST, format!("not a directory: {rel}")));
    }
    let mut entries: Vec<Value> = Vec::new();
    let read_dir =
        std::fs::read_dir(&dir).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if EXCLUDED_LISTING_ENTRIES.contains(&name.as_str()) {
            continue;
        }
        let file_type = entry
            .file_type()
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let is_dir = file_type.is_dir();
        let rel_path = if rel.is_empty() {
            name.clone()
        } else {
            format!("{}/{}", rel.trim_end_matches('/'), name)
        };
        entries.push(json!({
            "name": name,
            "type": if is_dir { "directory" } else { "file" },
            "path": rel_path,
        }));
    }
    entries.sort_by(|a, b| {
        let a_dir = a["type"] == "directory";
        let b_dir = b["type"] == "directory";
        b_dir
            .cmp(&a_dir)
            .then(a["name"].as_str().cmp(&b["name"].as_str()))
    });
    Ok(Json(json!({ "path": rel, "entries": entries })))
}

/// GET /v1/files/read?path=... 读取文本文件内容。
///
/// 整读进前端编辑器（Monaco），超大文本会拖垮渲染——超上限直接 413 拒绝。
async fn files_read(
    State(state): State<SharedState>,
    identity: Identity,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let rel = q.get("path").map(std::string::String::as_str).unwrap_or("");
    let path = resolve_target_preview(
        &state,
        identity.partition(),
        rel,
        q.get("workspace_path").map(std::string::String::as_str),
    )
    .await?;
    if !path.is_file() {
        return Err((StatusCode::NOT_FOUND, format!("not a file: {rel}")));
    }
    let meta =
        std::fs::metadata(&path).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if meta.len() > MAX_TEXT_PREVIEW_BYTES {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            text_too_large_msg(meta.len()),
        ));
    }
    let content = std::fs::read_to_string(&path)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "path": rel, "content": content })))
}

/// 文本预览上限：整读进 Monaco 编辑器，超大文本会拖垮前端渲染。
const MAX_TEXT_PREVIEW_BYTES: u64 = 8 * 1024 * 1024;

/// base64 预览上限：二进制预览（xlsx/slides/word）需整读进内存并 base64
/// 编码后塞进 JSON 响应，超大文件会同时拖垮后端与前端；媒体类（音视频/
/// 图片/PDF）应走 [`files_raw`] 流式端点。
const MAX_BASE64_PREVIEW_BYTES: u64 = 32 * 1024 * 1024;

/// 超限错误信息（前端 LoadFallback 直接展示）。
fn too_large_msg(len: u64, limit: u64, kind: &str) -> String {
    format!(
        "文件过大（{:.1} MB），超过 {} MB {}上限；请改用系统应用打开",
        len as f64 / (1024.0 * 1024.0),
        limit / (1024 * 1024),
        kind
    )
}

/// 文本预览超限提示。
fn text_too_large_msg(len: u64) -> String {
    too_large_msg(len, MAX_TEXT_PREVIEW_BYTES, "文本预览")
}

/// base64 预览超限提示。
fn base64_too_large_msg(len: u64) -> String {
    too_large_msg(len, MAX_BASE64_PREVIEW_BYTES, "预览")
}

/// 以 `ServeFile` 转发文件字节：Range 断点续播、ETag、按扩展名的 MIME 推断，
/// 浏览器渐进加载，不整读进内存（区别于 base64 端点）。
async fn serve_file_response(
    path: std::path::PathBuf,
    headers: axum::http::HeaderMap,
) -> Result<axum::response::Response, (StatusCode, String)> {
    // 透传原请求头（Range / If-None-Match 等预条件）到合成请求。
    let mut req = axum::http::Request::builder()
        .method(axum::http::Method::GET)
        .uri("/")
        .body(axum::body::Body::empty())
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    *req.headers_mut() = headers;
    use tower::ServiceExt as _;
    // tower-http 0.7 起 ServeFile 的 Service 错误类型为 Infallible（不可能失败），
    // 无需 map_err；空 match 消费不可达错误分支。
    let response = match tower_http::services::ServeFile::new(path)
        .oneshot(req)
        .await
        .map(|res| res.map(axum::body::Body::new))
    {
        Ok(response) => response,
        Err(e) => match e {},
    };
    Ok(response)
}

/// GET /v1/files/raw?path=... 流式返回文件字节（供 `<video>`/`<audio>`/`<img>`/
/// `<iframe pdf>` 直接以 URL 播放）。
async fn files_raw(
    State(state): State<SharedState>,
    identity: Identity,
    headers: axum::http::HeaderMap,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Result<axum::response::Response, (StatusCode, String)> {
    let rel = q.get("path").map(std::string::String::as_str).unwrap_or("");
    let path = resolve_target_preview(
        &state,
        identity.partition(),
        rel,
        q.get("workspace_path").map(std::string::String::as_str),
    )
    .await?;
    if !path.is_file() {
        return Err((StatusCode::NOT_FOUND, format!("not a file: {rel}")));
    }
    serve_file_response(path, headers).await
}

/// GET /v1/files/serve-token：发放 HTML 预览镜像 token（`{"token": "<hex32>"}`）。
///
/// `/v1/files/serve/{token}/*` 对 `Origin: null` 放行（沙箱 iframe 预览的源为
/// 不透明 null），token 是唯一门禁——本端点路径**不**匹配 `/v1/files/serve/`
/// 前缀豁免，仍走来源白名单（localhost / tauri），外部网页的沙箱 iframe
/// （Origin: null）拿不到 token，也就无法经 serve 端点读任意本机文件。
async fn files_serve_token(State(state): State<SharedState>) -> Json<Value> {
    Json(json!({ "token": state.serve_token }))
}

/// GET /v1/files/serve/{token}/{*path} 按绝对路径镜像文件（供 HTML 预览解析相对引用）。
///
/// 与 [`files_raw`] 的差别是路径在 URL 路径段里而非查询参数：HTML 预览把
/// `<base href>` 指向该文件所在目录的镜像 URL，`./app.js`、`style.css`、
/// CSS 内 `url()`、动态 `import()` 等相对引用由浏览器按目录自然拼接，无需
/// 改写 HTML 内容。只读语义与 `files_raw` 一致（`resolve_readonly_absolute`）。
///
/// token 段必填且须与本进程启动期生成的 `serve_token`（AppState 字段）一致
/// （403）：该端点对 `Origin: null` 放行，没有 token 就等于对全网开放任意
/// 文件读取。
async fn files_serve(
    State(state): State<SharedState>,
    axum::extract::Path((token, path)): axum::extract::Path<(String, String)>,
    headers: axum::http::HeaderMap,
) -> Result<axum::response::Response, (StatusCode, String)> {
    if token != state.serve_token {
        return Err((StatusCode::FORBIDDEN, "invalid serve token".to_string()));
    }
    // 公共路径（/v1/files/serve/）：无 Identity 注入，按座位分区（未登录回退公共根）。
    let partition = state.seat.partition_or_public(&state.data_dir);
    let abs = resolve_readonly_absolute(&allowed_roots(&state, &partition).await, &path)?;
    if !abs.is_file() {
        return Err((StatusCode::NOT_FOUND, format!("not a file: {path}")));
    }
    serve_file_response(abs, headers).await
}

/// GET /v1/files/base64?path=... 读取文件为 base64（供 xlsx/slides/word 等需
/// 字节解析的预览）。媒体类预览请改走 [`files_raw`]。
async fn files_base64(
    State(state): State<SharedState>,
    identity: Identity,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let rel = q.get("path").map(std::string::String::as_str).unwrap_or("");
    let path = resolve_target_preview(
        &state,
        identity.partition(),
        rel,
        q.get("workspace_path").map(std::string::String::as_str),
    )
    .await?;
    if !path.is_file() {
        return Err((StatusCode::NOT_FOUND, format!("not a file: {rel}")));
    }
    let meta =
        std::fs::metadata(&path).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if meta.len() > MAX_BASE64_PREVIEW_BYTES {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            base64_too_large_msg(meta.len()),
        ));
    }
    let bytes =
        std::fs::read(&path).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(Json(json!({ "path": rel, "base64": encoded })))
}

/// POST /v1/files/write 写入文件 { path, content }。
async fn files_write(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let rel = body
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing path".to_string()))?;
    let content = body.get("content").and_then(|v| v.as_str()).unwrap_or("");
    let path = resolve_target(
        &state,
        identity.partition(),
        rel,
        body.get("workspace_path").and_then(|v| v.as_str()),
    )
    .await?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }
    std::fs::write(&path, content)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    maybe_group_push(&state, &path, GroupPush::Write).await;
    Ok(Json(json!({ "ok": true, "path": rel })))
}

/// POST /v1/files/mkdir 创建目录 { path }。
async fn files_mkdir(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let rel = body
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing path".to_string()))?;
    let path = resolve_target(
        &state,
        identity.partition(),
        rel,
        body.get("workspace_path").and_then(|v| v.as_str()),
    )
    .await?;
    std::fs::create_dir_all(&path)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    maybe_group_push(&state, &path, GroupPush::Mkdir).await;
    Ok(Json(json!({ "ok": true, "path": rel })))
}

/// DELETE /v1/files?path=... 删除文件/目录。
async fn files_delete(
    State(state): State<SharedState>,
    identity: Identity,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let rel = q.get("path").map(std::string::String::as_str).unwrap_or("");
    let path = resolve_target(
        &state,
        identity.partition(),
        rel,
        q.get("workspace_path").map(std::string::String::as_str),
    )
    .await?;
    if !path.exists() {
        return Err((StatusCode::NOT_FOUND, format!("not found: {rel}")));
    }
    if path.is_dir() {
        std::fs::remove_dir_all(&path)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    } else {
        std::fs::remove_file(&path)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }
    maybe_group_push(&state, &path, GroupPush::Delete).await;
    Ok(Json(json!({ "ok": true, "path": rel })))
}

/// DELETE /v1/files/rename 重命名 { oldPath, newPath }。
async fn files_rename(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let old_rel = body
        .get("oldPath")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing oldPath".to_string()))?;
    let new_rel = body
        .get("newPath")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing newPath".to_string()))?;
    let old_path = resolve_target(
        &state,
        identity.partition(),
        old_rel,
        body.get("workspace_path").and_then(|v| v.as_str()),
    )
    .await?;
    let new_path = resolve_target(
        &state,
        identity.partition(),
        new_rel,
        body.get("workspace_path").and_then(|v| v.as_str()),
    )
    .await?;
    if !old_path.exists() {
        return Err((StatusCode::NOT_FOUND, format!("not found: {old_rel}")));
    }
    if let Some(parent) = new_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }
    std::fs::rename(&old_path, &new_path)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    // 群镜像内重命名：上传新路径 + 删除旧路径（旧/新分别判定是否落在镜像内）。
    if let Some(chat) = state.group_chat.as_ref() {
        let old_in_mirror = ava_server::group_workspace::split_mirror_path(&old_path);
        let new_in_mirror = ava_server::group_workspace::split_mirror_path(&new_path);
        match (old_in_mirror, new_in_mirror) {
            (Some((gid, old_rel)), Some((gid2, new_rel))) if gid == gid2 => {
                if let Err(e) =
                    ava_server::group_workspace::push_rename(chat, &gid, &old_rel, &new_rel).await
                {
                    tracing::warn!("group workspace push rename: {e}");
                }
            }
            (Some((gid, old_rel)), None) => {
                if let Err(e) = ava_server::group_workspace::push_delete(chat, &gid, &old_rel).await
                {
                    tracing::warn!("group workspace push rename(delete old): {e}");
                }
            }
            (_, Some((gid, new_rel))) => {
                if let Err(e) = ava_server::group_workspace::push_write(chat, &gid, &new_rel).await
                {
                    tracing::warn!("group workspace push rename(write new): {e}");
                }
            }
            (None, None) => {}
        }
    }
    Ok(Json(
        json!({ "ok": true, "oldPath": old_rel, "newPath": new_rel }),
    ))
}

// ---- 浏览器控制（Browser Control）端点 ----

/// 查询浏览器控制服务（ava-daemon）状态。
async fn browser_status(State(state): State<SharedState>) -> Json<Value> {
    let status = state.browser.status().await;
    Json(json!({
        "running": status.running,
        "pid": status.pid,
        "port": status.port,
        "extension_connected": status.extension_connected,
        "extension_version": status.extension_version,
        "enabled": state.browser.enabled(),
    }))
}

/// 启动浏览器控制服务（ava-daemon）。
async fn browser_start(State(state): State<SharedState>) -> Json<Value> {
    match state.browser.start().await {
        Ok(pid) => Json(json!({ "ok": true, "pid": pid })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

/// 停止浏览器控制服务（ava-daemon）。
async fn browser_stop(State(state): State<SharedState>) -> Json<Value> {
    match state.browser.stop().await {
        Ok(()) => Json(json!({ "ok": true })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

/// 关闭 ava-daemon 并优雅退出 ava-server。
///
/// 由 ava-app 退出时调用：先停掉 ava-daemon（避免其成为孤儿进程残留），随后触发
/// 本进程的优雅退出（`shutdown_tx` → `main` 的 `with_graceful_shutdown`），待当前
/// 请求处理完成后进程自行结束。若 daemon 停止失败仍返回失败，由调用方决定是否强杀。
async fn browser_shutdown(State(state): State<SharedState>) -> Json<Value> {
    // 1. 关闭 ava-daemon。
    if let Err(e) = state.browser.stop().await {
        return Json(json!({ "ok": false, "error": format!("daemon stop failed: {e}") }));
    }
    // 2. 触发 ava-server 优雅退出。
    let _ = state.shutdown_tx.send(true);
    Json(json!({ "ok": true, "shutdown": true }))
}

/// 检测本机支持的浏览器（Chrome / Edge）。
async fn browser_browsers() -> Json<Value> {
    Json(json!({ "browsers": ava_server::browser_install::detect_browsers() }))
}

/// 安装扩展包到数据目录稳定路径（按版本幂等），返回供「加载已解压」的路径。
async fn browser_install_package(State(state): State<SharedState>) -> Json<Value> {
    let source = ava_server::browser_install::resolve_extension_source();
    match ava_server::browser_install::install_extension_package(&source, &state.data_dir) {
        Ok(result) => Json(serde_json::to_value(result).unwrap_or_else(|_| json!({}))),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

/// 打开指定浏览器的扩展管理页。请求体：`{ "browser": "chrome" | "edge" }`。
async fn browser_open_extensions(
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let id = body
        .get("browser")
        .and_then(Value::as_str)
        .ok_or((StatusCode::BAD_REQUEST, "missing browser id".into()))?;
    let browser = ava_server::browser_install::detect_browsers()
        .into_iter()
        .find(|b| b.id == id)
        .ok_or((StatusCode::BAD_REQUEST, format!("不支持的浏览器: {id}")))?;
    match ava_server::browser_install::open_extensions_page(&browser) {
        Ok(()) => Ok(Json(json!({ "ok": true }))),
        Err(e) => Ok(Json(json!({ "ok": false, "error": e }))),
    }
}

/// 向浏览器控制服务（ava-daemon）提交命令。
/// 请求体：`{ "action": "...", "params": {...} }`。
async fn browser_command(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let action = body
        .get("action")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing action".to_string()))?;
    let params = body.get("params").cloned().unwrap_or_else(|| json!({}));
    let result = state
        .browser
        .send_command(action, params)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(serde_json::to_value(result).map_err(|e| {
        (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}

/// POST /v1/browser/result：前端回传内置浏览器命令执行结果，按 request_id 回填 oneshot。
///
/// 载荷：`{ request_id, ok, data?, error? }`。未匹配到等待中的命令返回 404。
async fn browser_result(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let request_id = body
        .get("request_id")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing request_id".to_string()))?
        .to_string();
    let result = ava_server::browser_cmd::BrowserResult {
        ok: body
            .get("ok")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        data: body.get("data").cloned(),
        error: body
            .get("error")
            .and_then(|v| v.as_str())
            .map(str::to_string),
    };
    tracing::info!(
        %request_id,
        ok = result.ok,
        error = ?result.error,
        data_len = result.data.as_ref().map(|d| d.to_string().len()).unwrap_or(0),
        "browser/result: 收到前端 HTTP 回传"
    );
    let matched = state.browser_router.on_result(&request_id, result).await;
    if !matched {
        tracing::warn!(%request_id, "browser/result: 回传未匹配（命令已超时移除或重复回传）");
        return Err((
            StatusCode::NOT_FOUND,
            format!("no pending browser command for request_id: {request_id}"),
        ));
    }
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/browser/event：前端上报内置浏览器页面状态（tab_loaded / snapshot_stale /
/// element_picked 等），当前记录日志（事件广播到前端由浏览器视图内闭环处理）。
async fn browser_event(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let event_type = body
        .get("type")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing type".to_string()))?
        .to_string();
    tracing::debug!(event_type = %event_type, payload = %body.get("payload").cloned().unwrap_or(json!({})), "browser event");
    let _ = &state;
    Ok(Json(json!({ "ok": true })))
}

// ---- 终端（Terminal）端点 ----

/// GET /v1/terminal/list 列出所有终端会话。
async fn terminal_list(State(state): State<SharedState>) -> Json<Value> {
    let sessions = state.terminal.list().await;
    Json(json!({ "sessions": sessions }))
}

/// POST /v1/terminal/create 创建工作目录下的新终端 { cwd }。
/// cwd 语义与 files 端点一致：相对路径锚定工作区根（沙箱内）；
/// 绝对路径须落在允许根目录集合（注册工作区/会话工作区/团队工作空间）之下。
async fn terminal_create(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let rel = body.get("cwd").and_then(|v| v.as_str()).unwrap_or("");
    let dir = if rel.is_empty() {
        state.workspace_root.clone()
    } else if std::path::Path::new(rel).is_absolute() {
        resolve_allowed_absolute(&allowed_roots(&state, identity.partition()).await, rel)?
    } else {
        let dir = resolve_workspace_path(&state.workspace_root, rel)?;
        if !dir.is_dir() {
            return Err((StatusCode::BAD_REQUEST, format!("not a directory: {rel}")));
        }
        dir
    };
    let id = state
        .terminal
        .create(dir)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true, "id": id })))
}

/// POST /v1/terminal/write 向会话写入命令 { id, input }。
async fn terminal_write(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let id = body
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing id".to_string()))?;
    let input = body.get("input").and_then(|v| v.as_str()).unwrap_or("");
    state
        .terminal
        .write(id, input)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// GET /v1/terminal/read?id=... 读取并清空会话输出（原始 ANSI 字节流 + 状态）。
async fn terminal_read(
    State(state): State<SharedState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let id = q.get("id").map(std::string::String::as_str).unwrap_or("");
    let r = state
        .terminal
        .read(id)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let status = if r.running { "running" } else { "exited" };
    Ok(Json(json!({
        "id": id,
        "output": r.output,
        "status": status,
        "exit_code": r.exit_code,
    })))
}

/// POST /v1/terminal/resize 调整会话终端尺寸 { id, cols, rows }。
async fn terminal_resize(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let id = body
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing id".to_string()))?;
    let cols = body
        .get("cols")
        .and_then(serde_json::Value::as_u64)
        .and_then(|v| u16::try_from(v).ok())
        .ok_or((StatusCode::BAD_REQUEST, "invalid cols".to_string()))?;
    let rows = body
        .get("rows")
        .and_then(serde_json::Value::as_u64)
        .and_then(|v| u16::try_from(v).ok())
        .ok_or((StatusCode::BAD_REQUEST, "invalid rows".to_string()))?;
    state
        .terminal
        .resize(id, cols, rows)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/terminal/close 关闭会话 { id }。
async fn terminal_close(
    State(state): State<SharedState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let id = body
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing id".to_string()))?;
    state
        .terminal
        .close(id)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(json!({ "ok": true })))
}

// ---- Git 审查（Review）端点 ----

async fn git_cwd(
    state: &SharedState,
    partition: &ava_harness::transcript::UserPartition,
    q: &std::collections::HashMap<String, String>,
) -> Result<std::path::PathBuf, (StatusCode, String)> {
    let wp = q.get("workspace_path").map(std::string::String::as_str);
    resolve_workspace_root(state, partition, wp.filter(|s| !s.trim().is_empty())).await
}

/// GET /v1/git/status?cwd=... 工作区 git 状态。
async fn git_status(
    State(state): State<SharedState>,
    identity: Identity,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let cwd = git_cwd(&state, identity.partition(), &q).await?;
    let status = state
        .git
        .status(&cwd)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(status))
}

/// GET /v1/git/diff?cwd=... 工作区差异。
async fn git_diff(
    State(state): State<SharedState>,
    identity: Identity,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let cwd = git_cwd(&state, identity.partition(), &q).await?;
    let diff = state
        .git
        .diff(&cwd)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(diff))
}

/// GET /v1/git/log?cwd=...&limit=... 最近提交。
async fn git_log(
    State(state): State<SharedState>,
    identity: Identity,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let cwd = git_cwd(&state, identity.partition(), &q).await?;
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(20);
    let log = state
        .git
        .log(&cwd, limit)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(log))
}

/// 文件 / 浏览器 / 终端 / Git 端点路由。
pub fn router() -> Router<SharedState> {
    use axum::routing::{delete, get, post};

    Router::new()
        .route("/v1/files/list", get(files_list))
        .route("/v1/files/read", get(files_read))
        .route("/v1/files/raw", get(files_raw))
        .route("/v1/files/serve-token", get(files_serve_token))
        .route("/v1/files/serve/{token}/{*path}", get(files_serve))
        .route("/v1/files/base64", get(files_base64))
        .route("/v1/files/write", post(files_write))
        .route("/v1/files/mkdir", post(files_mkdir))
        .route("/v1/files", delete(files_delete))
        .route("/v1/files/rename", delete(files_rename))
        .route("/v1/browser/status", get(browser_status))
        .route("/v1/browser/start", post(browser_start))
        .route("/v1/browser/stop", post(browser_stop))
        .route("/v1/browser/shutdown", post(browser_shutdown))
        .route("/v1/browser/browsers", get(browser_browsers))
        .route("/v1/browser/install-package", post(browser_install_package))
        .route("/v1/browser/open-extensions", post(browser_open_extensions))
        .route("/v1/browser/command", post(browser_command))
        .route("/v1/browser/result", post(browser_result))
        .route("/v1/browser/event", post(browser_event))
        .route("/v1/terminal/list", get(terminal_list))
        .route("/v1/terminal/create", post(terminal_create))
        .route("/v1/terminal/write", post(terminal_write))
        .route("/v1/terminal/read", get(terminal_read))
        .route("/v1/terminal/resize", post(terminal_resize))
        .route("/v1/terminal/close", post(terminal_close))
        .route("/v1/git/status", get(git_status))
        .route("/v1/git/diff", get(git_diff))
        .route("/v1/git/log", get(git_log))
}
