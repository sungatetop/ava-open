//! `square_skill_client` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 内存 axum 服务模拟 square 端点，覆盖：列表/详情解析、status error 归一、
//! 401/404 状态映射、download 文件名解析、`.avaskill` 解密失败文案与临时目录
//! 约定（`ava_square_client_<pid>`，结束清理）。

use std::sync::{Arc, Mutex};

use axum::routing::get;
use axum::Json;
use serde_json::json;

use super::{decrypt_zip_bytes, SquareApiError, SquareSkillClient};

/// 启动内存 mock square（监听 127.0.0.1 随机端口），返回 base URL 与已访问路径。
async fn spawn_mock_square(routes: axum::Router) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(Mutex::new(Vec::new()));
    let hits_for_log = Arc::clone(&hits);
    let app = axum::Router::new()
        .merge(routes)
        .layer(axum::middleware::from_fn(
            move |req: axum::http::Request<axum::body::Body>, next: axum::middleware::Next| {
                let hits = Arc::clone(&hits_for_log);
                async move {
                    hits.lock().unwrap().push(req.uri().to_string());
                    next.run(req).await
                }
            },
        ));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, hits)
}

fn client(base: String) -> SquareSkillClient {
    SquareSkillClient::new(base).unwrap()
}

#[tokio::test]
async fn list_skills_parses_skills_array_and_encodes_query() {
    let (base, hits) = spawn_mock_square(axum::Router::new().route(
        "/square/v1/skills",
        get(|| async {
            Json(json!({
                "status": "success",
                "skills": [
                    {"id": "SK-1", "name": "demo-skill", "version": "1.0.0",
                     "description": "演示", "download_count": 3, "is_encrypted": false}
                ],
                "total": 1, "page": 1, "limit": 20, "favorite_ids": [],
            }))
        }),
    ))
    .await;
    let body = client(base)
        .list_skills(Some("中文 关键词"), Some(2), Some(5), None)
        .await
        .unwrap();
    assert_eq!(body["skills"][0]["name"], "demo-skill");
    assert_eq!(body["total"], 1);
    let paths = hits.lock().unwrap().join(";");
    assert!(paths.contains("q=%E4%B8%AD%E6%96%87%20%E5%85%B3%E9%94%AE%E8%AF%8D"));
    assert!(paths.contains("page=2"));
    assert!(paths.contains("limit=5"));
}

#[tokio::test]
async fn skill_detail_prefers_by_name_and_wraps_skill_object() {
    let (base, hits) = spawn_mock_square(axum::Router::new().route(
        "/square/v1/skills/by-name/{name}",
        get(|| async {
            Json(json!({
                "status": "success",
                "skill": {"id": "SK-9", "name": "demo", "skill_content": "# demo"}
            }))
        }),
    ))
    .await;
    let skill = client(base).skill_detail("demo", None).await.unwrap();
    assert_eq!(skill["skill_content"], "# demo");
    assert!(hits.lock().unwrap()[0].contains("/by-name/demo"));
}

#[tokio::test]
async fn status_error_maps_to_square_error() {
    let (base, _hits) = spawn_mock_square(axum::Router::new().route(
        "/square/v1/skills",
        get(|| async { Json(json!({"status": "error", "message": "服务内部错误"})) }),
    ))
    .await;
    let err = client(base)
        .list_skills(None, None, None, None)
        .await
        .unwrap_err();
    assert!(matches!(&err, SquareApiError::Square(m) if m == "服务内部错误"));
    assert!(err.to_result_json()["hint"].is_null());
}

#[tokio::test]
async fn auth_failure_message_lifts_to_unauthorized_with_hint() {
    let (base, _hits) = spawn_mock_square(axum::Router::new().route(
        "/square/v1/auth/profile",
        get(|| async {
            Json(json!({"status": "error", "message": "未登录或登录已过期"}))
        }),
    ))
    .await;
    let err = client(base).profile("stale-token").await.unwrap_err();
    assert!(matches!(err, SquareApiError::Unauthorized));
    let result = err.to_result_json();
    assert!(result["hint"]
        .as_str()
        .unwrap()
        .contains("重新登录企业账号"));
}

#[tokio::test]
async fn download_returns_bytes_and_disposition_filename() {
    let (base, _hits) = spawn_mock_square(axum::Router::new().route(
        "/square/v1/skills/by-name/{name}/download",
        get(|| async {
            let mut headers = axum::http::HeaderMap::new();
            headers.insert(
                axum::http::header::CONTENT_DISPOSITION,
                "attachment; filename=\"demo.avaskill\"".parse().unwrap(),
            );
            (axum::http::StatusCode::OK, headers, Vec::<u8>::new())
        }),
    ))
    .await;
    let downloaded = client(base).download("demo", None, None).await.unwrap();
    assert_eq!(downloaded.filename, "demo.avaskill");
}

#[tokio::test]
async fn download_version_targets_versioned_path_and_404_maps_not_found() {
    let (base, hits) = spawn_mock_square(axum::Router::new().route(
        "/square/v1/skills/by-name/{name}/versions/{version}/download",
        get(|| async { axum::http::StatusCode::NOT_FOUND }),
    ))
    .await;
    let err = client(base)
        .download("demo", Some("2.0.0"), None)
        .await
        .unwrap_err();
    assert!(matches!(err, SquareApiError::NotFound));
    assert!(hits.lock().unwrap()[0].contains("/versions/2.0.0/download"));
}

#[tokio::test]
async fn decrypt_zip_bytes_rejects_invalid_archive_with_message() {
    // 非法 zip 输入 → 统一错误文案（真实加密包的口令不一致同走此路径）。
    let err = decrypt_zip_bytes(b"not a zip", "whatever").unwrap_err();
    assert!(err.contains("技能包解压失败"));
}

#[test]
fn not_configured_error_carries_login_hint() {
    let result = SquareApiError::NotConfigured.to_result_json();
    assert_eq!(result["ok"], false);
    assert!(result["hint"].as_str().unwrap().contains("企业账号"));
}

#[test]
fn disposition_filename_parser_handles_quoted_and_bare_forms() {
    assert_eq!(
        super::parse_disposition_filename("attachment; filename=\"a.skill\""),
        Some("a.skill".into())
    );
    assert_eq!(
        super::parse_disposition_filename("attachment; filename=b.avaskill"),
        Some("b.avaskill".into())
    );
    assert_eq!(super::parse_disposition_filename("attachment"), None);
}

#[test]
fn urlencoding_lite_escapes_reserved_characters() {
    assert_eq!(super::urlencoding_lite("a b&c=d#e"), "a%20b%26c%3Dd%23e");
}
