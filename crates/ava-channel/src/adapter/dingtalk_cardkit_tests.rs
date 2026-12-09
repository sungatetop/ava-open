//! `dingtalk_cardkit` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn deliver_body_group_and_robot() {
    let group = build_deliver_body("track-1", DeliverScope::Group, "robot-1", "cidABC");
    assert_eq!(
        group,
        json!({
            "outTrackId": "track-1",
            "openSpaceId": "dtv1.card//IM_GROUP.cidABC",
            "imGroupOpenDeliverModel": { "robotCode": "robot-1" },
        })
    );
    let robot = build_deliver_body("track-2", DeliverScope::Robot, "robot-1", "staff9");
    assert_eq!(
        robot,
        json!({
            "outTrackId": "track-2",
            "openSpaceId": "dtv1.card//IM_ROBOT.staff9",
            "imRobotOpenDeliverModel": {
                "spaceType": "IM_ROBOT",
                "robotCode": "robot-1",
                "extension": { "dynamicSummary": "true" },
            },
        })
    );
}

#[test]
fn create_body_matches_official_payload() {
    let body = build_create_body("track-1", OFFICIAL_AI_CARD_TEMPLATE_ID);
    assert_eq!(
        body,
        json!({
            "cardTemplateId": OFFICIAL_AI_CARD_TEMPLATE_ID,
            "outTrackId": "track-1",
            "cardData": { "cardParamMap": { "config": "{\"autoLayout\":true}" } },
            "callbackType": "STREAM",
            "imGroupOpenSpaceModel": { "supportForward": true },
            "imRobotOpenSpaceModel": { "supportForward": true },
        })
    );
}

#[test]
fn instances_body_inputing_without_update_options() {
    let body = build_instances_body("track", FLOW_INPUTING, "内容", false, "msgContent");
    assert_eq!(
        body,
        json!({
            "outTrackId": "track",
            "cardData": { "cardParamMap": {
                "flowStatus": "2",
                "msgContent": "内容",
                "staticMsgContent": "",
                "sys_full_json_obj": "{\"order\":[\"msgContent\"]}",
                "config": "{\"autoLayout\":true}",
            }},
        })
    );
}

#[test]
fn instances_body_finished_carries_update_options() {
    let body = build_instances_body("track", FLOW_FINISHED, "终稿", true, "msgContent");
    assert_eq!(body["cardData"]["cardParamMap"]["flowStatus"], json!("3"));
    assert_eq!(
        body["cardUpdateOptions"],
        json!({ "updateCardDataByKey": true })
    );
}

#[test]
fn stream_frame_full_content_and_trailing_newline_trim() {
    // 非末帧：isFull=true 全量帧 + 裁尾换行（防 `<br>` 闪烁）。
    let frame = build_stream_frame_body("track", "g1", "第一段\n\n", false, "msgContent");
    assert_eq!(
        frame,
        json!({
            "outTrackId": "track",
            "guid": "g1",
            "key": "msgContent",
            "content": "第一段",
            "isFull": true,
            "isFinalize": false,
            "isError": false,
        })
    );
    // 末帧：保留换行 + isFinalize。
    let last = build_stream_frame_body("track", "g2", "终稿\n\n", true, "msgContent");
    assert_eq!(last["content"], json!("终稿\n\n"));
    assert_eq!(last["isFinalize"], json!(true));
}

#[test]
fn normalize_normalizes_crlf_and_inserts_table_blank_line() {
    assert_eq!(normalize("a\r\nb"), "a\nb");
    assert_eq!(
        normalize("前置\n| a | b |\n| --- | --- |\n| 1 | 2 |"),
        "前置\n\n| a | b |\n| --- | --- |\n| 1 | 2 |"
    );
    // 已有空行不重复插入。
    assert_eq!(
        normalize("前置\n\n| a | b |\n| --- | --- |"),
        "前置\n\n| a | b |\n| --- | --- |"
    );
    // 表格在文首无需补行。
    assert_eq!(normalize("| a |\n| --- |"), "| a |\n| --- |");
}

#[test]
fn render_live_merges_tool_lines_and_trims_text() {
    let segments = vec![
        LiveSegment::Text("答案开始\n".to_string()),
        LiveSegment::Tool {
            name: "web_search".to_string(),
            done: false,
        },
        LiveSegment::Tool {
            name: "read_file".to_string(),
            done: true,
        },
        LiveSegment::Text("\n中间文本".to_string()),
        LiveSegment::Tool {
            name: "calc".to_string(),
            done: false,
        },
    ];
    assert_eq!(
        render_live(&segments),
        "答案开始\n\n> ⚙️ web_search 执行中…\n> ⚙️ read_file ✓\n\n中间文本\n\n> ⚙️ calc 执行中…"
    );
}

#[test]
fn render_live_drops_blank_text_and_handles_tool_only() {
    assert_eq!(render_live(&[LiveSegment::Text("  \n".to_string())]), "");
    let tools = vec![
        LiveSegment::Tool {
            name: "a".to_string(),
            done: false,
        },
        LiveSegment::Tool {
            name: "b".to_string(),
            done: false,
        },
    ];
    assert_eq!(render_live(&tools), "> ⚙️ a 执行中…\n> ⚙️ b 执行中…");
}

#[test]
fn card_capability_opens_on_permanent_permission_failure() {
    let mut cap = CardCapability::default();
    assert!(cap.available());
    // 限流/服务端错误不是能力缺失。
    assert!(!cap.record_failure("card POST /v1.0/card/streaming failed 429: too many"));
    assert!(cap.available());
    assert!(!cap.record_failure("card PUT /v1.0/card/instances failed 500: internal"));
    assert!(cap.available());
    // 403 + 卡片端点 → 熔断打开。
    assert!(cap.record_failure(
        "card PUT https://api.dingtalk.com/v1.0/card/streaming failed 403: forbidden"
    ));
    assert!(!cap.available());
    assert_eq!(
        cap.reason(),
        Some("钉钉 AI Card 权限不可用：card PUT https://api.dingtalk.com/v1.0/card/streaming failed 403: forbidden")
    );
}

#[test]
fn card_capability_reason_names_streaming_permission() {
    let mut cap = CardCapability::default();
    assert!(cap.record_failure(
        "card POST /v1.0/card/instances failed 403: Card.Streaming.Write denied"
    ));
    assert_eq!(
        cap.reason(),
        Some("缺少钉钉应用权限 Card.Streaming.Write")
    );
    // 与卡片无关的 403 不触发熔断。
    let mut other = CardCapability::default();
    assert!(!other.record_failure("robot send failed 403: AccessDenied"));
    assert!(other.available());
}

#[test]
fn qps_limit_detection() {
    assert!(is_qps_limit(429, ""));
    assert!(is_qps_limit(200, "qps limit exceeded"));
    assert!(is_qps_limit(500, "Too Many Requests"));
    assert!(is_qps_limit(500, "RATE LIMIT"));
    assert!(!is_qps_limit(500, "internal error"));
}

#[test]
fn gen_ids_are_unique_and_wire_shaped() {
    let track_a = gen_out_track_id();
    let track_b = gen_out_track_id();
    assert_ne!(track_a, track_b);
    assert!(track_a.starts_with("dshdt_"));
    let guid_a = gen_guid();
    let guid_b = gen_guid();
    assert_ne!(guid_a, guid_b);
    assert!(guid_a.contains('_'));
}

#[test]
fn ai_card_state_appends_and_settles_tools() {
    let mut state = AiCardState::new("track".to_string());
    state.append_text("你");
    state.append_text("好");
    assert_eq!(
        state.segments,
        vec![LiveSegment::Text("你好".to_string())]
    );
    state.push_tool("web_search");
    state.append_text("结果");
    state.finish_tool("web_search");
    assert_eq!(
        state.segments,
        vec![
            LiveSegment::Text("你好".to_string()),
            LiveSegment::Tool {
                name: "web_search".to_string(),
                done: true,
            },
            LiveSegment::Text("结果".to_string()),
        ]
    );
    // 未知工具名不误伤已完成行。
    state.finish_tool("missing");
    assert_eq!(
        state.segments[1],
        LiveSegment::Tool {
            name: "web_search".to_string(),
            done: true,
        }
    );
}

#[test]
fn ai_card_state_content_after_carry_skips_settled_prefix() {
    let mut state = AiCardState::new("track".to_string());
    state.append_text("第一部分\n\n第二部分");
    assert_eq!(state.content_after_carry(), "第一部分\n\n第二部分");
    state.carry_offset = "第一部分\n\n".chars().count();
    assert_eq!(state.content_after_carry(), "第二部分");
}

#[test]
fn degraded_state_blocks_card_path_only() {
    let state = AiCardState::degraded();
    assert!(state.downgraded);
    assert!(state.out_track_id.is_empty());
}
