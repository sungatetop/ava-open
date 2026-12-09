//! SkillHub（腾讯技能市场）端点：搜索 / 详情 / 安装（zip 下载 → 复用导入链落盘）。
//!
//! 读面经 [`ava_server::skillhub`] 代理上游匿名接口；安装复用 `SkillsManager::
//! import_archive`（zip 规范校验 → scope 落盘 → 启用 → 重扫），与本地导入同链路。

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use ava_server::skillhub;

use crate::SharedState;

/// 上游不可达（网络失败 / 非成功状态码）：统一 502，前端已有友好文案。
fn hub_down(message: String) -> (StatusCode, String) {
    (StatusCode::BAD_GATEWAY, message)
}

#[derive(Deserialize)]
pub struct HubSearchQuery {
    pub q: Option<String>,
    pub page: Option<u32>,
    pub page_size: Option<u32>,
}

/// `GET /v1/skill-hub/skills?q=&page=&pageSize=`：搜索 SkillHub 技能（`q` 缺省
/// 返回热门列表，按下载量降序）。返回字段对齐本地广场 `SkillSquareItem`。
pub async fn search_hub_skills(
    Query(query): Query<HubSearchQuery>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let result = skillhub::search(
        query.q.as_deref(),
        query.page.unwrap_or(1),
        query.page_size.unwrap_or(24),
    )
    .await
    .map_err(hub_down)?;
    Ok(Json(json!({
        "skills": result.skills,
        "total": result.total,
        "page": result.page,
        "pageSize": result.page_size,
    })))
}

#[derive(Deserialize)]
pub struct HubDetailQuery {
    pub namespace: Option<String>,
}

/// `GET /v1/skill-hub/skills/{slug}?namespace=`：技能详情（安全报告 / 统计 /
/// 发布者等，归一化后原样返回）。
pub async fn get_hub_skill(
    Path(slug): Path<String>,
    Query(query): Query<HubDetailQuery>,
) -> Result<Json<Value>, (StatusCode, String)> {
    skillhub::detail(&slug, query.namespace.as_deref())
        .await
        .map(Json)
        .map_err(hub_down)
}

#[derive(Deserialize)]
pub struct HubInstallBody {
    /// 下载键（上游搜索条目 `slug`）。
    pub slug: String,
    /// 命名空间 handle（不带 `@`；缺省走 COS 兜底链）。
    pub namespace: Option<String>,
    /// 安装作用域：`global | project`（缺省 project，与本地广场安装一致）。
    pub scope: Option<String>,
}

/// `POST /v1/skill-hub/install`：下载上游 zip → `import_archive` 校验并安装到
/// 目标 scope（自动启用）。企业源与社区源均可匿名下载，未知 slug 下载 404 → 502。
pub async fn install_hub_skill(
    State(state): State<SharedState>,
    Json(body): Json<HubInstallBody>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let slug = body.slug.trim().to_string();
    if slug.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "slug is required".to_string()));
    }
    let bytes = skillhub::download_zip(&slug, body.namespace.as_deref())
        .await
        .map_err(hub_down)?;
    let scope = body.scope.as_deref().unwrap_or("project");
    state
        .skills
        .import_archive(&bytes, scope)
        .map(Json)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))
}
