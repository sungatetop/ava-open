//! `search_parser` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn build_url_encodes_query() {
    assert_eq!(
        build_search_url("bing", "hello world").unwrap(),
        "https://www.bing.com/search?q=hello%20world"
    );
    assert_eq!(
        build_search_url("baidu", "rust 语言").unwrap(),
        "https://www.baidu.com/s?wd=rust%20%E8%AF%AD%E8%A8%80"
    );
    assert_eq!(
        build_search_url("duckduckgo", "x").unwrap(),
        "https://html.duckduckgo.com/html/?q=x"
    );
    assert!(build_search_url("unknown", "x").is_err());
}

#[test]
fn parse_engine_case_insensitive() {
    assert_eq!(parse_engine("Bing").unwrap(), SearchEngineType::Bing);
    assert_eq!(parse_engine("DDG").unwrap(), SearchEngineType::DuckDuckGo);
    assert!(parse_engine("foo").is_err());
}

#[test]
fn parse_bing_html() {
    let html = r#"
    <html><body>
      <ol id="b_results">
        <li class="b_algo">
          <h2><a href="https://example.com/rust">Rust Lang</a></h2>
          <div class="b_caption"><p>A systems language.</p></div>
        </li>
      </ol>
    </body></html>"#;
    let items = SearchParser::parse_html_content(html, &SearchEngineType::Bing, 10).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0],
        SearchItem {
            title: "Rust Lang".into(),
            snippet: "A systems language.".into(),
            link: "https://example.com/rust".into(),
        }
    );
}

#[test]
fn parse_baidu_html() {
    let html = r#"
    <html><body>
      <div class="result">
        <h3><a href="https://example.com/a">Title A</a></h3>
        <div class="c-abstract">Snippet A</div>
      </div>
    </body></html>"#;
    let items = SearchParser::parse_html_content(html, &SearchEngineType::Baidu, 10).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].title, "Title A");
    assert_eq!(items[0].link, "https://example.com/a");
}

#[test]
fn parse_duckduckgo_relative_link() {
    let html = r#"
    <html><body>
      <div class="result">
        <a class="result__a" href="//duckduckgo.com/l/?uddg=x">Duck</a>
        <div class="result__snippet">S</div>
      </div>
    </body></html>"#;
    let items =
        SearchParser::parse_html_content(html, &SearchEngineType::DuckDuckGo, 10).unwrap();
    assert_eq!(items.len(), 1);
    assert!(items[0].link.starts_with("https:"));
}

#[test]
fn parse_empty_returns_empty() {
    let items = SearchParser::parse_html_content("<html></html>", &SearchEngineType::Bing, 5)
        .unwrap();
    assert!(items.is_empty());
}
