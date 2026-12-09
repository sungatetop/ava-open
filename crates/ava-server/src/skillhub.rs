//! skillhub — 腾讯 SkillHub（skillhub.cn）技能市场接入（读面代理 + 下载）。
//!
//! 上游契约与端点实测见 `docs/ava-app/references/skillhub-api-research.md`：
//! 读操作（搜索/详情/下载）全部匿名可用；本模块经 ava-server 代理上游（规避
//! WebView CORS 不确定性），并把上游字段归一化为 ava 技能广场 `SkillSquareItem`
//! 语义（`source: "community" | "enterprise"`、`namespace` 坐标、`stats` 统计）。
//!
//! 端点：
//! - 搜索：`GET /api/skills?page=&pageSize=&sortBy=&order=&keyword=`（`{code,data}` 包裹）
//! - 详情：`GET /api/v1/skills/{slug}?namespace=`（裸 JSON）
//! - 下载：`GET /api/v1/download?slug=&namespace=`（302 → COS 版本化 zip），
//!   兜底 COS 静态直链（legacy，仅非 namespace 社区技能）。
//!
//! 安装（zip 校验/落盘/启用/重扫）不在此模块：handler 拿到 zip 字节后直接复用
//! `SkillsManager::import_archive`（`ava_harness::skills::extract_skill_zip` 校验链）。

use std::time::Duration;

use serde_json::{json, Value};

/// 上游 API 根（读面匿名可用）。
const API_ROOT: &str = "https://api.skillhub.cn";

/// 下载兜底链（COS 直链；上游主链 404/网络失败时使用）。
const COS_FALLBACK_BASE: &str = "https://skillhub-1388575217.cos.ap-guangzhou.myqcloud.com/skills";

/// 读面请求超时。
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// 下载请求超时（zip 体积可达数十 MB）。
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);

fn http_client(timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .unwrap_or_default()
}

/// 归一化后的搜索结果集。
pub struct HubSearch {
    pub skills: Vec<Value>,
    pub total: u64,
    pub page: u32,
    pub page_size: u32,
}

/// 搜索 SkillHub 技能（分页浏览端点，按下载量降序；`q` 为 None/空白时不带 keyword，
/// 返回热门列表，用作广场默认视图）。
pub async fn search(q: Option<&str>, page: u32, page_size: u32) -> Result<HubSearch, String> {
    let page = page.max(1);
    let page_size = page_size.clamp(1, 50);
    let mut url = format!(
        "{API_ROOT}/api/skills?page={page}&pageSize={page_size}&sortBy=downloads&order=desc"
    );
    if let Some(q) = q.filter(|q| !q.trim().is_empty()) {
        url.push_str("&keyword=");
        url.push_str(&urlencoding::encode(q.trim()));
    }

    let body: Value = http_client(READ_TIMEOUT)
        .get(&url)
        .header("User-Agent", "ava-app/0.1")
        .send()
        .await
        .map_err(|e| format!("SkillHub unreachable: {e}"))?
        .error_for_status()
        .map_err(|e| format!("SkillHub returned {e}"))?
        .json()
        .await
        .map_err(|e| format!("invalid SkillHub response: {e}"))?;

    let data = body.get("data").cloned().unwrap_or(Value::Null);
    let raw_skills = data
        .get("skills")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let total = data.get("total").and_then(Value::as_u64).unwrap_or(0);
    let skills: Vec<Value> = raw_skills.iter().filter_map(normalize_skill).collect();
    Ok(HubSearch {
        skills,
        total,
        page,
        page_size,
    })
}

/// 取上游对象的字符串字段（trim 后非空返回，否则 None）。
fn str_field(source: &Value, key: &str) -> Option<String> {
    source
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// 归一化上游 skill 条目 → ava 技能广场字段（对齐 `SkillSquareItem`）。
///
/// 兼容 `/api/skills`（分页浏览）与 `/api/v1/search`（关键词搜索）两种响应形态：
/// `displayName|name`、`summary|description`、`icon_url|iconUrl`、`updated_at|updatedAt`
/// 均做双字段回退；缺 `slug` 的脏数据剔除。
fn normalize_skill(item: &Value) -> Option<Value> {
    let slug = str_field(item, "slug")?;
    let display_name = str_field(item, "displayName").or_else(|| str_field(item, "name"));
    let summary = str_field(item, "summary").or_else(|| str_field(item, "description"));
    let author = item
        .pointer("/namespace/handle")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| str_field(item, "author"))
        .or_else(|| str_field(item, "publisher"));
    let category = str_field(item, "category");
    let icon_url = str_field(item, "icon_url").or_else(|| str_field(item, "iconUrl"));
    let updated_at = item
        .get("updated_at")
        .or_else(|| item.get("updatedAt"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let verified = item
        .pointer("/publisher/verified")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let namespace = normalize_namespace(item.get("namespace"));
    Some(json!({
        "slug": slug,
        "name": slug,
        "displayName": display_name.unwrap_or_else(|| slug.clone()),
        "summary": summary.unwrap_or_default(),
        "description": str_field(item, "description").unwrap_or_default(),
        "version": str_field(item, "version").unwrap_or_default(),
        "author": author.unwrap_or_default(),
        "category": category,
        "iconUrl": icon_url,
        "license": str_field(item, "license"),
        // 上游 source 取值 community | enterprise（企业源下载 404，安装期自然报错）。
        "source": str_field(item, "source").unwrap_or_else(|| "community".to_string()),
        "namespace": namespace,
        "updatedAt": updated_at,
        "installed": false,
        "enabled": false,
        "stats": {
            "downloads": item.get("downloads").and_then(Value::as_u64).unwrap_or(0),
            "stars": item.get("stars").and_then(Value::as_u64).unwrap_or(0),
            "installs": item.get("installs").and_then(Value::as_u64).unwrap_or(0),
        },
        "labels": item.get("labels").cloned().unwrap_or(Value::Null),
        "verified": verified,
        "hubUrl": format!("https://skillhub.cn/skills/{slug}"),
    }))
}

/// 归一化 namespace 坐标（非对象 → null）。
fn normalize_namespace(raw: Option<&Value>) -> Value {
    match raw {
        Some(ns) if ns.is_object() => json!({
            "canonicalName": str_field(ns, "canonicalName")
                .or_else(|| str_field(ns, "handle")),
            "handle": str_field(ns, "handle"),
            "publicSlug": str_field(ns, "publicSlug"),
        }),
        _ => Value::Null,
    }
}

/// 技能详情（归一化）。
///
/// 上游响应：`{skill: {...}, latestVersion: {...}, namespace, owner, publisher,
/// securityReports: {keen, sanbu}, contentZhAvailable}`。归一化保留安全报告
/// 原结构（status/statusText/reportUrl，科恩 keen 与云鼎 sanbu），供 UI 安全徽章。
pub async fn detail(slug: &str, namespace: Option<&str>) -> Result<Value, String> {
    let mut url = format!("{API_ROOT}/api/v1/skills/{}", urlencoding::encode(slug));
    if let Some(ns) = namespace.map(str::trim).filter(|ns| !ns.is_empty()) {
        url.push_str("?namespace=");
        url.push_str(&urlencoding::encode(ns.trim_start_matches('@')));
    }

    let body: Value = http_client(READ_TIMEOUT)
        .get(&url)
        .header("User-Agent", "ava-app/0.1")
        .send()
        .await
        .map_err(|e| format!("SkillHub unreachable: {e}"))?
        .error_for_status()
        .map_err(|e| format!("SkillHub returned {e}"))?
        .json()
        .await
        .map_err(|e| format!("invalid SkillHub response: {e}"))?;

    let skill = body.get("skill").cloned().unwrap_or(Value::Null);
    let inner_slug = str_field(&skill, "slug").unwrap_or_else(|| slug.to_string());
    let stats = skill.get("stats").cloned().unwrap_or(Value::Null);
    let stat = |key: &str| stats.get(key).and_then(Value::as_u64).unwrap_or(0);
    let namespace_value = normalize_namespace(body.get("namespace"));
    let verified = skill
        .get("verified")
        .and_then(Value::as_bool)
        .or_else(|| body.pointer("/publisher/verified").and_then(Value::as_bool))
        .unwrap_or(false);
    Ok(json!({
        "slug": inner_slug,
        "displayName": str_field(&skill, "displayName")
            .or_else(|| str_field(&skill, "name"))
            .unwrap_or_else(|| inner_slug.clone()),
        "summary": str_field(&skill, "summary").unwrap_or_default(),
        "overviewMd": str_field(&skill, "overviewMd").unwrap_or_default(),
        "category": str_field(&skill, "category"),
        "iconUrl": str_field(&skill, "iconUrl"),
        "version": body
            .pointer("/latestVersion/version")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        "changelog": body.pointer("/latestVersion/changelog").cloned().unwrap_or(Value::Null),
        "source": str_field(&skill, "source").unwrap_or_else(|| "community".to_string()),
        "namespace": namespace_value,
        "owner": body
            .pointer("/owner/displayName")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| str_field(&skill, "author"))
            .unwrap_or_default(),
        "publisherName": body
            .pointer("/publisher/name")
            .and_then(Value::as_str)
            .map(str::to_string),
        "verified": verified,
        "downloads": stat("downloads"),
        "stars": stat("stars"),
        "installs": stat("installs"),
        "labels": skill.get("labels").cloned().unwrap_or(Value::Null),
        "securityReports": body.get("securityReports").cloned().unwrap_or(Value::Null),
        "updatedAt": skill
            .get("updatedAt")
            .or_else(|| skill.get("updated_at"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        "hubUrl": format!("https://skillhub.cn/skills/{inner_slug}"),
    }))
}

/// 下载技能 zip 字节：主链 `/api/v1/download?slug=&namespace=`（302 → COS，reqwest
/// 默认跟随重定向）失败后兜底 COS 静态直链；双链皆败报错。
///
/// `namespace` 传 handle（不带 `@`）：主链走 `package_cos_key` 版本化路径。实测
/// 2026-11：社区（community/clawhub）与企业（enterprise）源均可匿名下载（企业源
/// 早期 404 已放开），仅未知 slug 失败。
pub async fn download_zip(slug: &str, namespace: Option<&str>) -> Result<Vec<u8>, String> {
    let slug = slug.trim();
    if slug.is_empty() {
        return Err("slug is empty".to_string());
    }
    let mut primary = format!(
        "{API_ROOT}/api/v1/download?slug={}",
        urlencoding::encode(slug)
    );
    if let Some(ns) = namespace.map(str::trim).filter(|ns| !ns.is_empty()) {
        primary.push_str("&namespace=");
        primary.push_str(&urlencoding::encode(ns.trim_start_matches('@')));
    }
    let fallback = format!("{COS_FALLBACK_BASE}/{}.zip", urlencoding::encode(slug));
    for url in [primary, fallback] {
        let bytes = http_client(DOWNLOAD_TIMEOUT)
            .get(&url)
            .header("User-Agent", "ava-app/0.1")
            .send()
            .await;
        let bytes = match bytes {
            Ok(response) => match response.error_for_status() {
                Ok(response) => response.bytes().await,
                Err(error) => Err(error),
            },
            Err(error) => Err(error),
        };
        match bytes {
            Ok(bytes) => return Ok(bytes.to_vec()),
            // 主链 404（未知 slug）等 → 兜底直链，双败统一报错。
            Err(_) => continue,
        }
    }
    Err(format!(
        "SkillHub skill \"{slug}\" is not downloadable (unknown slug or upstream unavailable)"
    ))
}

#[cfg(test)]
#[path = "skillhub_tests.rs"]
mod tests;
