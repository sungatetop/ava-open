//! `web_search` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn parse_duckduckgo_extracts_results() {
    let html = r#"
    <html><body>
    <div class="result">
        <a class="result__a" href="/d=example">Example Title</a>
        <a class="result__snippet">Example snippet text.</a>
    </div>
    <div class="result">
        <a class="result__a" href="//external.com/x">External Link</a>
        <a class="result__snippet">Another snippet.</a>
    </div>
    </html></body>"#;
    let items = parse_duckduckgo(html, 8).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].title, "Example Title");
    assert!(items[0].link.starts_with("https://duckduckgo.com"));
    assert_eq!(items[1].link, "https://external.com/x");
}

#[test]
fn parse_duckduckgo_empty() {
    let items = parse_duckduckgo("<html><body>no results</body></html>", 8).unwrap();
    assert!(items.is_empty());
}

#[test]
fn search_result_shape() {
    let v = search_result(
        "q",
        "bing",
        vec![SearchItem {
            title: "t".into(),
            snippet: "s".into(),
            link: "l".into(),
        }],
    );
    assert_eq!(v["query"], "q");
    assert_eq!(v["engine"], "bing");
    assert_eq!(v["count"], 1);
    assert_eq!(v["results"][0]["title"], "t");
}
