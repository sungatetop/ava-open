//! `feishu_cardkit` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn request_urls_match_open_api() {
    assert_eq!(create_card_url(), "https://open.feishu.cn/open-apis/cardkit/v1/cards");
    assert_eq!(
        update_element_url("cd_1"),
        "https://open.feishu.cn/open-apis/cardkit/v1/cards/cd_1/elements/content/content"
    );
    assert_eq!(
        update_note_url("cd_1"),
        "https://open.feishu.cn/open-apis/cardkit/v1/cards/cd_1/elements/note/content"
    );
    assert_eq!(
        card_settings_url("cd_1"),
        "https://open.feishu.cn/open-apis/cardkit/v1/cards/cd_1/settings"
    );
    assert_eq!(
        delete_card_url("cd_1"),
        "https://open.feishu.cn/open-apis/cardkit/v1/cards/cd_1"
    );
}

#[test]
fn card_json_matches_streaming_contract() {
    let card = build_cardkit_card_json("hi", None);
    assert_eq!(card["schema"], "2.0");
    assert_eq!(card["config"]["streaming_mode"], true);
    assert_eq!(card["config"]["summary"]["content"], GENERATING_SUMMARY);
    // 正文元素在前，note 元素空内容起步（收尾 PUT 写入耗时）。
    assert_eq!(card["body"]["elements"][0]["tag"], "markdown");
    assert_eq!(card["body"]["elements"][0]["element_id"], "content");
    assert_eq!(card["body"]["elements"][0]["content"], "hi");
    assert_eq!(card["body"]["elements"][1]["tag"], "note");
    assert_eq!(card["body"]["elements"][1]["element_id"], "note");
    assert_eq!(card["body"]["elements"][1]["elements"][0]["content"], "");
    // 默认无 header（保持现有卡片外观）。
    assert!(card.get("header").is_none());
}

#[test]
fn card_json_renders_header_only_with_title() {
    let card = build_cardkit_card_json("hi", Some("Ava"));
    assert_eq!(card["header"]["title"]["tag"], "plain_text");
    assert_eq!(card["header"]["title"]["content"], "Ava");
    assert_eq!(card["header"]["template"], "blue");
    // 无 title 时不渲染 header。
    let plain = build_cardkit_card_json("hi", None);
    assert!(plain.get("header").is_none());
}

#[test]
fn note_update_body_carries_content_only() {
    assert_eq!(build_note_update_body("⏱ 48s"), json!({ "content": "⏱ 48s" }));
}

#[test]
fn create_body_embeds_card_json_as_string() {
    let card = build_cardkit_card_json("hi", None);
    let body = build_create_body(&card);
    assert_eq!(body["type"], "card_json");
    assert_eq!(body["data"], card.to_string());
}

#[test]
fn element_update_body_carries_idempotency_fields() {
    let body = build_element_update_body("text", 7, "u-1");
    assert_eq!(body["content"], "text");
    assert_eq!(body["sequence"], 7);
    assert_eq!(body["uuid"], "u-1");
}

#[test]
fn settings_close_body_disables_streaming_and_truncates_summary() {
    let body = build_settings_close_body("s", 9, "u-2");
    assert_eq!(body["sequence"], 9);
    assert_eq!(body["uuid"], "u-2");
    let settings: Value =
        serde_json::from_str(body["settings"].as_str().expect("settings str")).expect("json");
    assert_eq!(settings["streaming_mode"], false);
    assert_eq!(settings["summary"]["content"], "s");
}

#[test]
fn settings_close_summary_truncates_by_chars_not_bytes() {
    // 60 个多字节中文字符：按字符截断到 50，不产生半字符。
    let summary = "思".repeat(60);
    let body = build_settings_close_body(&summary, 1, "u-3");
    let settings: Value =
        serde_json::from_str(body["settings"].as_str().expect("settings str")).expect("json");
    let content = settings["summary"]["content"].as_str().expect("content");
    assert_eq!(content.chars().count(), 50);
    assert_eq!(content, "思".repeat(50));
    // 短摘要原样保留。
    let short = build_settings_close_body("简短", 1, "u-4");
    let settings: Value =
        serde_json::from_str(short["settings"].as_str().expect("settings str")).expect("json");
    assert_eq!(settings["summary"]["content"], "简短");
}

#[test]
fn cardkit_ids_sequence_increments_and_uuid_unique() {
    let mut ids = CardKitIds::default();
    let mut uuids = std::collections::HashSet::new();
    for expected in 1..=3 {
        let (seq, uuid) = ids.next();
        assert_eq!(seq, expected);
        assert!(uuids.insert(uuid));
    }
}
