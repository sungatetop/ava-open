//! `web` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn normalize_upgrades_http_to_https_for_remote() {
    assert_eq!(
        normalize_fetch_url("http://example.com/a").unwrap(),
        "https://example.com/a"
    );
}

#[test]
fn normalize_keeps_localhost_http() {
    assert_eq!(
        normalize_fetch_url("http://127.0.0.1:8080/x").unwrap(),
        "http://127.0.0.1:8080/x"
    );
}

#[test]
fn normalize_rejects_invalid_url() {
    assert!(normalize_fetch_url("not a url").is_err());
}

#[test]
fn html_to_text_strips_tags_and_entities() {
    let html = "<html><body><p>Hello &amp; world</p><p>  spaced  </p></body></html>";
    assert_eq!(html_to_text(html), "Hello & world spaced");
}

#[test]
fn normalize_content_handles_non_html() {
    assert_eq!(normalize_fetched_content("  plain text  ", "text/plain"), "plain text");
}

#[test]
fn schema_requires_only_url_and_exposes_extract_opt_in() {
    let tool = FetchUrlTool::new();
    let schema = tool.definition().input_schema;
    assert_eq!(schema["required"], json!(["url"]));
    assert!(schema["properties"]["extract"].is_object());
    assert!(schema["properties"]["prompt"].is_object());
}

#[tokio::test]
async fn extract_without_prompt_errors_before_network() {
    let tool = FetchUrlTool::new();
    let err = run_fetch(
        &tool,
        CancellationToken::new(),
        json!({ "url": "https://example.com", "extract": true }),
        "call-1",
    )
    .await
    .unwrap_err();
    assert_eq!(err, "WebFetch: prompt is required when extract is true");
}
