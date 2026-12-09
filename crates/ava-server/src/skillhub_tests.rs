//! `skillhub` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 覆盖上游响应归一化（`/api/skills` 与 `/api/v1/search` 两种形态）与 namespace
//! 坐标兜底；网络面（search/detail/download_zip）依赖真实上游，按项目约定由
//! 真实 API 冒烟验证，不做模拟。

use super::{normalize_namespace, normalize_skill};
use serde_json::{json, Value};

/// `/api/skills` 分页浏览条目（字段实测自 ava_square 接入，2026-11）。
#[test]
fn normalize_skill_browse_shape() {
    let item = json!({
        "slug": "pdf-image-text-extractor",
        "displayName": "PDF和图片文字提取",
        "summary": "提取 PDF 与图片中的文字",
        "description": "完整描述",
        "version": "1.0.13",
        "category": "office-efficiency",
        "downloads": 309991,
        "stars": 190,
        "namespace": {
            "canonicalName": "@user_5f9c21aa/pdf-image-text-extractor",
            "handle": "user_5f9c21aa",
            "publicSlug": "pdf-image-text-extractor",
        },
        "updatedAt": 1793263777255_u64,
    });
    let normalized = normalize_skill(&item).expect("slug 存在应归一化成功");
    assert_eq!(
        normalized,
        json!({
            "slug": "pdf-image-text-extractor",
            "name": "pdf-image-text-extractor",
            "displayName": "PDF和图片文字提取",
            "summary": "提取 PDF 与图片中的文字",
            "description": "完整描述",
            "version": "1.0.13",
            "author": "user_5f9c21aa",
            "category": "office-efficiency",
            "iconUrl": Value::Null,
            "license": Value::Null,
            "source": "community",
            "namespace": {
                "canonicalName": "@user_5f9c21aa/pdf-image-text-extractor",
                "handle": "user_5f9c21aa",
                "publicSlug": "pdf-image-text-extractor",
            },
            "updatedAt": 1793263777255_u64,
            "installed": false,
            "enabled": false,
            "stats": {"downloads": 309991, "stars": 190, "installs": 0},
            "labels": Value::Null,
            "verified": false,
            "hubUrl": "https://skillhub.cn/skills/pdf-image-text-extractor",
        })
    );
}

/// `/api/v1/search` 搜索条目形态：snake_case `icon_url` / `updated_at`、
/// `publisher.verified` 认证、`source` 透传。
#[test]
fn normalize_skill_search_shape() {
    let item = json!({
        "slug": "dev-god",
        "name": "Dev God",
        "description": "描述（无 summary 字段）",
        "version": "1.2.4",
        "source": "enterprise",
        "downloads": 10601417,
        "installs": 378,
        "labels": {"requires_api_key": "true"},
        "icon_url": "https://example.test/icon.png",
        "updated_at": 1793263777255_u64,
        "publisher": {"name": "阿客实验室", "verified": true},
        "namespace": {"canonicalName": "@ake/dev-god", "handle": "ake"},
    });
    let normalized = normalize_skill(&item).expect("slug 存在应归一化成功");
    assert_eq!(normalized["name"], "dev-god");
    assert_eq!(normalized["displayName"], "Dev God");
    assert_eq!(normalized["summary"], "描述（无 summary 字段）");
    assert_eq!(normalized["source"], "enterprise");
    assert_eq!(normalized["author"], "ake");
    assert_eq!(normalized["iconUrl"], "https://example.test/icon.png");
    assert_eq!(normalized["verified"], true);
    assert_eq!(normalized["labels"]["requires_api_key"], "true");
    assert_eq!(normalized["namespace"]["publicSlug"], Value::Null);
}

/// 缺 slug 剔除；displayName 缺省回退 slug；summary 双字段回退；source 缺省 community。
#[test]
fn normalize_skill_dirty_data_fallbacks() {
    assert!(normalize_skill(&json!({"name": "no-slug"})).is_none());

    let item = json!({"slug": "bare-skill"});
    let normalized = normalize_skill(&item).expect("slug 存在应归一化成功");
    assert_eq!(normalized["displayName"], "bare-skill");
    assert_eq!(normalized["summary"], "");
    assert_eq!(normalized["source"], "community");
    assert_eq!(normalized["namespace"], Value::Null);
}

/// namespace 非对象（缺省/脏数据）归一化为 null；handle 兜底 canonicalName。
#[test]
fn normalize_namespace_fallbacks() {
    assert_eq!(normalize_namespace(None), Value::Null);
    assert_eq!(
        normalize_namespace(Some(&json!("not-an-object"))),
        Value::Null
    );
    assert_eq!(
        normalize_namespace(Some(&json!({"handle": "ake"}))),
        json!({"canonicalName": "ake", "handle": "ake", "publicSlug": Value::Null})
    );
}
