//! `messages` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use serial_test::serial;

/// 构造一条携带 uuid 的文本消息 item（parent 链按需补）。
fn msg_item(
    uuid: &str,
    role: TranscriptRole,
    text: &str,
) -> ava_harness::transcript::TranscriptItem {
    ava_harness::transcript::TranscriptItem {
        item_type: "message".to_string(),
        uuid: Some(uuid.to_string()),
        parent_uuid: None,
        message: Some(ava_harness::transcript::TranscriptMessage {
            role,
            content: vec![TranscriptBlock::Text {
                text: text.to_string(),
            }],
            source: None,
        }),
        result: None,
        subtype: None,
        is_meta: None,
        session_id: None,
        agent_name: None,
        context_usage: None,
        error: None,
        ts_ms: None,
    }
}

fn window_ids(window: &(Vec<MessageDto>, bool)) -> Vec<&str> {
    window.0.iter().map(|m| m.id.as_str()).collect()
}

#[test]
#[serial]
fn model_error_result_projects_persisted_error_with_fallback() {
    // 携带 error 的 model_error result：notice 文本 = 错误详情（随 result item
    // 落盘，对齐 claude-code errors[]）；旧数据无 error 字段回退通用文案。
    let items = [
        ava_harness::transcript::TranscriptItem {
            item_type: "result".to_string(),
            uuid: Some("r1".to_string()),
            result: Some("model_error".to_string()),
            error: Some("input 251905 + output 4096 > 256000".to_string()),
            ..msg_item("r1", TranscriptRole::User, "")
        },
        ava_harness::transcript::TranscriptItem {
            item_type: "result".to_string(),
            uuid: Some("r2".to_string()),
            result: Some("model_error".to_string()),
            ..msg_item("r2", TranscriptRole::User, "")
        },
    ];
    let by_uuid: HashMap<&str, &ava_harness::transcript::TranscriptItem> = items
        .iter()
        .filter_map(|it| it.uuid.as_deref().map(|u| (u, it)))
        .collect();
    let dto = item_to_message(&items[0], "s1", Path::new(""), &by_uuid).unwrap();
    assert_eq!(dto.role, "notice");
    assert_eq!(
        dto.notice.unwrap().text,
        "input 251905 + output 4096 > 256000"
    );
    let dto = item_to_message(&items[1], "s1", Path::new(""), &by_uuid).unwrap();
    assert_eq!(dto.notice.unwrap().text, "本轮响应失败（模型错误）");
}

fn att(name: &str, mime: &str) -> AttachmentInput {
    AttachmentInput {
        name: name.to_string(),
        path: String::new(),
        r#type: mime.to_string(),
    }
}

#[test]
#[serial]
fn message_window_latest_page_and_has_more() {
    // 3 轮消息（u1/a1、u2/a2、u3）+ 尾部 completed result（不投影）：
    // max_turns=2 收最新 2 个完整轮次（u1 轮整体留给下一页，页边界不切割轮次）
    // 且 has_more=true；max_turns=3 收满全部轮次，自然扫尽 has_more=false。
    let items = vec![
        msg_item("u1", TranscriptRole::User, "q1"),
        msg_item("a1", TranscriptRole::Assistant, "r1"),
        msg_item("u2", TranscriptRole::User, "q2"),
        msg_item("a2", TranscriptRole::Assistant, "r2"),
        msg_item("u3", TranscriptRole::User, "q3"),
        ava_harness::transcript::TranscriptItem {
            item_type: "result".to_string(),
            uuid: Some("res1".to_string()),
            result: Some("completed".to_string()),
            ..msg_item("res1", TranscriptRole::User, "")
        },
    ];
    let by_uuid: HashMap<&str, &ava_harness::transcript::TranscriptItem> = items
        .iter()
        .filter_map(|it| it.uuid.as_deref().map(|u| (u, it)))
        .collect();
    let max_turns = 2;
    let window =
        project_message_window(&items, "s1", Path::new(""), &by_uuid, max_turns, None).unwrap();
    assert_eq!(window_ids(&window), ["u2", "a2", "u3"]);
    assert!(window.1, "仍有更早完整轮次应 has_more=true");
    let max_turns = 3;
    let window =
        project_message_window(&items, "s1", Path::new(""), &by_uuid, max_turns, None).unwrap();
    assert_eq!(window_ids(&window), ["u1", "a1", "u2", "a2", "u3"]);
    assert!(!window.1, "扫尽全部轮次应 has_more=false");
}

#[test]
#[serial]
fn message_window_cursor_page_exclusive_and_ordered() {
    // 游标 u2：收 u2 之前的旧方向轮次，升序返回；游标本身不包含。
    let items = vec![
        msg_item("u1", TranscriptRole::User, "q1"),
        msg_item("a1", TranscriptRole::Assistant, "r1"),
        msg_item("u2", TranscriptRole::User, "q2"),
    ];
    let by_uuid: HashMap<&str, &ava_harness::transcript::TranscriptItem> = items
        .iter()
        .filter_map(|it| it.uuid.as_deref().map(|u| (u, it)))
        .collect();
    let max_turns = 10;
    let window =
        project_message_window(&items, "s1", Path::new(""), &by_uuid, max_turns, Some("u2"))
            .unwrap();
    assert_eq!(window_ids(&window), ["u1", "a1"]);
    assert!(!window.1, "游标前无更早轮次应 has_more=false");
}

#[test]
#[serial]
fn message_window_unprojectable_items_do_not_count_as_turns() {
    // meta user / completed result 不投影：不构成轮次、不占轮数名额，也不割裂
    // 轮次边界。max_turns=1 收最新一轮；游标前翻跨 meta 仍收完整 u1 轮。
    let mut meta = msg_item("m1", TranscriptRole::User, "mention 规则");
    meta.is_meta = Some(true);
    let items = vec![
        msg_item("u1", TranscriptRole::User, "q1"),
        meta,
        msg_item("a1", TranscriptRole::Assistant, "r1"),
        msg_item("u2", TranscriptRole::User, "q2"),
        msg_item("a2", TranscriptRole::Assistant, "r2"),
    ];
    let by_uuid: HashMap<&str, &ava_harness::transcript::TranscriptItem> = items
        .iter()
        .filter_map(|it| it.uuid.as_deref().map(|u| (u, it)))
        .collect();
    let max_turns = 1;
    let window =
        project_message_window(&items, "s1", Path::new(""), &by_uuid, max_turns, None).unwrap();
    assert_eq!(window_ids(&window), ["u2", "a2"]);
    assert!(window.1, "u1 轮仍在游标方向应 has_more=true");
    let window =
        project_message_window(&items, "s1", Path::new(""), &by_uuid, max_turns, Some("u2"))
            .unwrap();
    assert_eq!(window_ids(&window), ["u1", "a1"]);
    assert!(!window.1);
}

#[test]
#[serial]
fn message_window_has_more_skips_unprojectable_tail() {
    // 收满轮次后旧方向仅剩不投影条目（meta user）：自然扫尽，不应误报 has_more。
    let mut meta = msg_item("m1", TranscriptRole::User, "内部上下文");
    meta.is_meta = Some(true);
    let items = vec![
        msg_item("u1", TranscriptRole::User, "q1"),
        msg_item("a1", TranscriptRole::Assistant, "r1"),
        meta,
    ];
    let by_uuid: HashMap<&str, &ava_harness::transcript::TranscriptItem> = items
        .iter()
        .filter_map(|it| it.uuid.as_deref().map(|u| (u, it)))
        .collect();
    let max_turns = 1;
    let window =
        project_message_window(&items, "s1", Path::new(""), &by_uuid, max_turns, None).unwrap();
    assert_eq!(window_ids(&window), ["u1", "a1"]);
    assert!(!window.1, "仅剩不投影条目不应 has_more=true");
}

#[test]
#[serial]
fn message_window_page_boundary_keeps_turn_intact() {
    // 轮尾 model_error notice（该轮 run 的终态投影）属于 u1 轮：触及轮次上限
    // 截断时随其轮次整体留给下一页，不残留当前页、也不被丢弃。
    let items = vec![
        msg_item("u1", TranscriptRole::User, "q1"),
        msg_item("a1", TranscriptRole::Assistant, "r1"),
        ava_harness::transcript::TranscriptItem {
            item_type: "result".to_string(),
            uuid: Some("res_err".to_string()),
            result: Some("model_error".to_string()),
            error: Some("boom".to_string()),
            ..msg_item("res_err", TranscriptRole::User, "")
        },
        msg_item("u2", TranscriptRole::User, "q2"),
        msg_item("a2", TranscriptRole::Assistant, "r2"),
    ];
    let by_uuid: HashMap<&str, &ava_harness::transcript::TranscriptItem> = items
        .iter()
        .filter_map(|it| it.uuid.as_deref().map(|u| (u, it)))
        .collect();
    let max_turns = 1;
    let window =
        project_message_window(&items, "s1", Path::new(""), &by_uuid, max_turns, None).unwrap();
    assert_eq!(window_ids(&window), ["u2", "a2"]);
    assert!(window.1);
    let window =
        project_message_window(&items, "s1", Path::new(""), &by_uuid, max_turns, Some("u2"))
            .unwrap();
    assert_eq!(window_ids(&window), ["u1", "a1", "res_err"]);
    assert!(!window.1);
}

#[test]
#[serial]
fn message_window_unknown_cursor_is_error() {
    let items = vec![msg_item("u1", TranscriptRole::User, "q1")];
    let by_uuid: HashMap<&str, &ava_harness::transcript::TranscriptItem> = items
        .iter()
        .filter_map(|it| it.uuid.as_deref().map(|u| (u, it)))
        .collect();
    let err = project_message_window(&items, "s1", Path::new(""), &by_uuid, 10, Some("nope"))
        .unwrap_err();
    assert!(err.contains("分页游标不存在"), "意外错误: {err}");
}

#[test]
#[serial]
fn media_note_by_mime_category() {
    assert_eq!(media_note(&[att("a.png", "image/png")]), "上传图片");
    assert_eq!(
        media_note(&[att("a.png", "image/png"), att("b.mp4", "video/mp4")]),
        "上传图片、上传视频"
    );
    assert_eq!(media_note(&[att("c.pdf", "application/pdf")]), "上传文件");
    assert_eq!(
        media_note(&[
            att("a.png", "image/png"),
            att("a2.jpg", "image/jpeg"),
            att("d.amr", "audio/amr"),
            att("c.pdf", "application/pdf"),
        ]),
        "上传图片、上传语音、上传文件"
    );
    assert_eq!(media_note(&[]), "");
}

#[test]
#[serial]
fn build_media_blocks_omits_text_block() {
    // 纯媒体消息：内容块仅媒体本体（说明文本走 meta_contexts 独立消息）。
    let dir = std::env::temp_dir().join(format!("ava_messages_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("m1_smoke.png");
    std::fs::write(&path, [0x89, b'P', b'N', b'G']).unwrap();
    let attachments = [AttachmentInput {
        name: "m1_smoke.png".to_string(),
        path: path.to_string_lossy().to_string(),
        r#type: "image/png".to_string(),
    }];
    let blocks = build_media_blocks(&attachments).unwrap();
    assert!(
        matches!(blocks.as_slice(), [InputContentBlock::Image { .. }]),
        "纯媒体块不应含 Text 块: {blocks:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn build_user_blocks_keeps_text_then_media() {
    // 图文混排：实际文本在前、媒体块随后（飞书/钉钉混排与桌面端上传共用）。
    let dir = std::env::temp_dir().join(format!("ava_messages_mix_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("m2_smoke.png");
    std::fs::write(&path, [0x89, b'P', b'N', b'G']).unwrap();
    let attachments = [AttachmentInput {
        name: "m2_smoke.png".to_string(),
        path: path.to_string_lossy().to_string(),
        r#type: "image/png".to_string(),
    }];
    let blocks = build_user_blocks("看看这张图", &attachments).unwrap();
    assert_eq!(blocks.len(), 2);
    assert!(matches!(&blocks[0], InputContentBlock::Text { text } if text == "看看这张图"));
    assert!(matches!(&blocks[1], InputContentBlock::Image { .. }));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn build_media_blocks_references_document_by_file_path() {
    // 文档类附件引用化（对齐 dsh）：不读盘、不内联二进制，File 块仅携带
    // `file://<绝对路径>` 引用；内容由模型经文件读取工具按需获取。
    let attachments = [AttachmentInput {
        name: "notes.txt".to_string(),
        path: r"C:\cache\ava\uploads\att-x-notes.txt".to_string(),
        r#type: "text/plain".to_string(),
    }];
    let blocks = build_media_blocks(&attachments).unwrap();
    assert_eq!(
        blocks,
        vec![InputContentBlock::File {
            name: "notes.txt".to_string(),
            file_data: r"file://C:\cache\ava\uploads\att-x-notes.txt".to_string(),
        }]
    );
}

#[test]
#[serial]
fn strip_slash_prefix_known_commands() {
    // 已知命令：剥离前缀取参数（标题派生用；落盘原文不受影响）。
    assert_eq!(strip_slash_prefix("/swarm 修复登录 bug"), "修复登录 bug");
    assert_eq!(strip_slash_prefix("/PLAN 重构数据层"), "重构数据层");
    assert_eq!(strip_slash_prefix("/Goal 完成周报"), "完成周报");
    assert_eq!(strip_slash_prefix("  /plan   多空白参数  "), "多空白参数");
    // 裸命令：参数为空（title_from 空文本返回 None，不覆盖既有标题）。
    assert_eq!(strip_slash_prefix("/swarm"), "");
}

#[test]
#[serial]
fn strip_slash_prefix_non_commands_unchanged() {
    // 未知命令、命令内嵌、普通斜杠路径均原样返回。
    assert_eq!(strip_slash_prefix("/compact"), "/compact");
    assert_eq!(strip_slash_prefix("/swarmish 任务"), "/swarmish 任务");
    assert_eq!(
        strip_slash_prefix("请看 /plan.md 文件"),
        "请看 /plan.md 文件"
    );
    assert_eq!(strip_slash_prefix("普通消息"), "普通消息");
}
