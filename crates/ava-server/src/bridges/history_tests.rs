//! `history` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use ava_harness::transcript::{TranscriptMessage, UserPartition};
use serial_test::serial;

/// 最小 item 构造（测试关注 role/content/subtype，血缘字段无关）。
fn item(
    item_type: &str,
    role: TranscriptRole,
    content: Vec<TranscriptBlock>,
    subtype: Option<&str>,
) -> TranscriptItem {
    TranscriptItem {
        item_type: item_type.into(),
        uuid: None,
        parent_uuid: None,
        message: Some(TranscriptMessage {
            role,
            content,
            source: None,
        }),
        result: None,
        subtype: subtype.map(str::to_string),
        is_meta: None,
        session_id: Some("s".into()),
        agent_name: None,
        context_usage: None,
        error: None,
        ts_ms: None,
    }
}

#[test]
#[serial]
fn hydrates_mixed_items_skipping_metadata() {
    let items = vec![
        item(
            "user",
            TranscriptRole::User,
            vec![
                TranscriptBlock::Text {
                    text: "看这张图".into(),
                },
                TranscriptBlock::Attachment {
                    name: "a.png".into(),
                    path: "data:image/png;base64,QUJD".into(),
                    mime: "image/png".into(),
                },
                TranscriptBlock::Attachment {
                    name: "notes.txt".into(),
                    path: "/tmp/notes.txt".into(),
                    mime: "text/plain".into(),
                },
            ],
            None,
        ),
        item(
            "assistant",
            TranscriptRole::Assistant,
            vec![
                TranscriptBlock::Thinking {
                    thinking: "想一下".into(),
                },
                TranscriptBlock::Text {
                    text: "好的".into(),
                },
                TranscriptBlock::ToolUse {
                    id: "t1".into(),
                    name: "ReadFile".into(),
                    input: serde_json::json!({"path": "a.txt"}),
                },
            ],
            None,
        ),
        item(
            "assistant",
            TranscriptRole::Tool,
            vec![
                TranscriptBlock::ToolResult {
                    tool_use_id: "t1".into(),
                    content: "文件内容".into(),
                    is_error: false,
                    images: vec!["data:image/png;base64,WFla".into()],
                    added_tool_names: Vec::new(),
                },
                TranscriptBlock::Text {
                    text: "[result of ReadFile]".into(),
                },
            ],
            None,
        ),
        // 元条目：notice / result 不进上下文。
        item(
            "notice",
            TranscriptRole::Notice,
            vec![TranscriptBlock::Text {
                text: "已压缩".into(),
            }],
            Some("compacted"),
        ),
        TranscriptItem {
            item_type: "result".into(),
            uuid: None,
            parent_uuid: None,
            message: None,
            result: Some("completed".into()),
            subtype: None,
            is_meta: None,
            session_id: Some("s".into()),
            agent_name: None,
            context_usage: None,
            error: None,
            ts_ms: None,
        },
    ];

    let out = items_to_agent_messages(&items);
    assert_eq!(
        out,
        vec![
            AgentMessage::User(UserMessage {
                content: vec![
                    InputContentBlock::Text {
                        text: "看这张图".into()
                    },
                    InputContentBlock::Image {
                        image_url: "data:image/png;base64,QUJD".into()
                    },
                    InputContentBlock::File {
                        name: "notes.txt".into(),
                        file_data: "/tmp/notes.txt".into(),
                    },
                ],
                meta: false,
                queue_id: None,
            }),
            AgentMessage::Assistant(AssistantMessage {
                content: vec![
                    ContentBlock::Thinking {
                        thinking: "想一下".into()
                    },
                    ContentBlock::Text {
                        text: "好的".into()
                    },
                    ContentBlock::ToolUse {
                        id: "t1".into(),
                        name: "ReadFile".into(),
                        input: serde_json::json!({"path": "a.txt"}),
                    },
                ],
                ..AssistantMessage::empty("")
            }),
            AgentMessage::ToolResult(ToolResultMessage {
                tool_call_id: "t1".into(),
                tool_name: "ReadFile".into(),
                content: vec![
                    ContentBlock::Text {
                        text: "文件内容".into()
                    },
                    ContentBlock::Image {
                        image_url: "data:image/png;base64,WFla".into()
                    },
                ],
                details: serde_json::Value::Null,
                is_error: false,
                added_tool_names: Vec::new(),
            }),
        ]
    );
}

#[test]
#[serial]
fn tool_name_falls_back_to_attribution_text() {
    let items = vec![
        item(
            "assistant",
            TranscriptRole::Tool,
            vec![TranscriptBlock::ToolResult {
                tool_use_id: "t404".into(),
                content: "ok".into(),
                is_error: false,
                images: Vec::new(),
                added_tool_names: Vec::new(),
            }],
            None,
        ),
        item(
            "assistant",
            TranscriptRole::Tool,
            vec![
                TranscriptBlock::ToolResult {
                    tool_use_id: "t405".into(),
                    content: "ok".into(),
                    is_error: false,
                    images: Vec::new(),
                    added_tool_names: Vec::new(),
                },
                TranscriptBlock::Text {
                    text: "[result of Bash]".into(),
                },
            ],
            None,
        ),
    ];
    let out = items_to_agent_messages(&items);
    let names: Vec<&str> = out
        .iter()
        .map(|m| match m {
            AgentMessage::ToolResult(t) => t.tool_name.as_str(),
            _ => "",
        })
        .collect();
    assert_eq!(names, vec!["", "Bash"]);
}

#[test]
#[serial]
fn restores_legacy_embedded_image_json() {
    let items = vec![item(
        "assistant",
        TranscriptRole::Tool,
        vec![TranscriptBlock::ToolResult {
            tool_use_id: "t1".into(),
            content: r#"{"type":"image","source":{"type":"base64","media_type":"image/png","data":"QUJD"}}"#.into(),
            is_error: false,
            images: Vec::new(),
            added_tool_names: Vec::new(),
        }],
        None,
    )];
    let out = items_to_agent_messages(&items);
    let AgentMessage::ToolResult(t) = &out[0] else {
        panic!("expected tool result")
    };
    assert_eq!(
        t.content,
        vec![ContentBlock::Image {
            image_url: "data:image/png;base64,QUJD".into()
        }]
    );
}

#[test]
#[serial]
fn load_history_missing_file_is_empty() {
    let dir = std::env::temp_dir().join(format!("ava_bridges_history_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = load_history(&UserPartition::public(&dir), &dir, "no-such-session").unwrap();
    assert_eq!(out, Vec::new());
    let _ = std::fs::remove_dir_all(&dir);
}

/// butler 虚拟工作区根必须映射到保留 transcript 目录，供记忆提取读取真实历史。
#[test]
#[serial]
fn butler_history_uses_reserved_transcript_dir() {
    let dir =
        std::env::temp_dir().join(format!("ava_bridges_butler_history_{}", std::process::id()));
    let partition = UserPartition::public(&dir);
    let store = ava_harness::transcript::SessionStore::butler_in(&partition).unwrap();
    let mut session = store.session(false).unwrap();
    let session_id = session.session_id.clone();
    session.append_user("u-butler", "记住管家对话").unwrap();
    let workspace = ava_harness::transcript::canonical_workspace_root(&dir.join("butler"));

    let entries = load_history_entries(&partition, &workspace, &session_id).unwrap();
    let uuids: Vec<Option<&str>> = entries.iter().map(|e| e.uuid.as_deref()).collect();
    assert_eq!(uuids, vec![Some("u-butler")]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// rewind 分叉：活跃链排除被遗弃分支（旧 user + 旧 assistant 不进上下文）。
#[test]
#[serial]
fn active_chain_excludes_abandoned_branch_after_rewind() {
    let mk = |uuid: &str, parent: Option<&str>, text: &str, role: TranscriptRole| TranscriptItem {
        item_type: "message".into(),
        uuid: Some(uuid.into()),
        parent_uuid: parent.map(str::to_string),
        message: Some(TranscriptMessage {
            role,
            content: vec![TranscriptBlock::Text { text: text.into() }],
            source: None,
        }),
        result: None,
        subtype: None,
        is_meta: None,
        session_id: Some("s".into()),
        agent_name: None,
        context_usage: None,
        error: None,
        ts_ms: None,
    };
    // 文件序：u0 → u1 → a1（第一轮）；rewind 到 u0 后分叉 u2 → a2。
    let items = vec![
        mk("u0", None, "开场", TranscriptRole::User),
        mk("u1", Some("u0"), "问题 v1", TranscriptRole::User),
        mk("a1", Some("u1"), "回答 v1", TranscriptRole::Assistant),
        mk("u2", Some("u0"), "问题 v2", TranscriptRole::User),
        mk("a2", Some("u2"), "回答 v2", TranscriptRole::Assistant),
    ];
    let texts: Vec<String> = items_to_agent_messages(&active_chain(&items))
        .iter()
        .map(|m| match m {
            AgentMessage::User(u) => match &u.content[0] {
                InputContentBlock::Text { text } => text.clone(),
                _ => String::new(),
            },
            AgentMessage::Assistant(a) => match &a.content[0] {
                ContentBlock::Text { text } => text.clone(),
                _ => String::new(),
            },
            _ => String::new(),
        })
        .collect();
    assert_eq!(texts, vec!["开场", "问题 v2", "回答 v2"]);
}

/// uuid 配对：空内容 assistant 与 notice 被跳过，不产生悬挂条目（M1 增量提取前提）。
#[test]
#[serial]
fn items_to_entries_pairs_uuids_without_hanging() {
    let mut u0 = item(
        "user",
        TranscriptRole::User,
        vec![TranscriptBlock::Text {
            text: "问题".into(),
        }],
        None,
    );
    u0.uuid = Some("u0".into());
    let mut a_empty = item("assistant", TranscriptRole::Assistant, vec![], None);
    a_empty.uuid = Some("a-empty".into());
    let mut notice = item(
        "notice",
        TranscriptRole::Notice,
        vec![TranscriptBlock::Text {
            text: "已压缩".into(),
        }],
        Some("compacted"),
    );
    notice.uuid = Some("n1".into());
    let mut t2 = item(
        "assistant",
        TranscriptRole::Tool,
        vec![TranscriptBlock::ToolResult {
            tool_use_id: "t1".into(),
            content: "ok".into(),
            is_error: false,
            images: Vec::new(),
            added_tool_names: Vec::new(),
        }],
        None,
    );
    t2.uuid = Some("t2".into());
    let entries = items_to_entries(&[u0, a_empty, notice, t2]);
    let uuids: Vec<Option<&str>> = entries.iter().map(|e| e.uuid.as_deref()).collect();
    assert_eq!(
        uuids,
        vec![Some("u0"), Some("t2")],
        "被跳过的消息不产生条目，uuid 与消息一一配对"
    );
}

/// sidechain 历史读取：真实 JSONL 落盘 → read_items → 同源水合
/// （notice/result 元条目不进上下文，工具名按先前 ToolUse 块重建）。
#[test]
#[serial]
fn load_sidechain_history_hydrates_and_skips_meta_entries() {
    let dir = std::env::temp_dir().join(format!("ava_bridges_sidechain_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ws = Path::new("/tmp/sidechain-ws");
    let mut s =
        ava_harness::transcript::Session::open_or_start(&dir, ws, "named-ab12-coder").unwrap();
    s.append_user(&ava_harness::transcript::next_uuid(), "任务：修复 bug")
        .unwrap();
    s.append_assistant(
        &ava_harness::transcript::next_uuid(),
        "好",
        "",
        &[(
            "t1".into(),
            "ReadFile".into(),
            serde_json::json!({"path": "a"}),
        )],
    )
    .unwrap();
    s.append_tool_result(
        &ava_harness::transcript::next_uuid(),
        "t1",
        "ReadFile",
        "内容".to_string(),
        false,
        None,
    )
    .unwrap();
    s.append_notice(
        &ava_harness::transcript::next_uuid(),
        "compacted",
        "stage=auto",
    )
    .unwrap();
    s.append_result(&ava_harness::transcript::next_uuid(), "success")
        .unwrap();
    let file = format!("{}.jsonl", s.session_id);

    let out = load_sidechain_history(&dir, &file).unwrap();
    assert_eq!(out.len(), 3, "notice/result 元条目不进上下文");
    assert!(matches!(&out[0], AgentMessage::User(u)
        if matches!(&u.content[0], InputContentBlock::Text { text } if text == "任务：修复 bug")));
    assert!(matches!(&out[1], AgentMessage::Assistant(_)));
    let AgentMessage::ToolResult(t) = &out[2] else {
        panic!("expected tool result")
    };
    assert_eq!(t.tool_name, "ReadFile");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 文件不存在 → 空历史（首次委派 fresh 启动，与 load_history NotFound 同语义）。
#[test]
#[serial]
fn load_sidechain_history_missing_file_is_empty() {
    let dir = std::env::temp_dir().join(format!(
        "ava_bridges_sidechain_empty_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let out = load_sidechain_history(&dir, "named-none-coder.jsonl").unwrap();
    assert_eq!(out, Vec::new());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 血缘断链（parent 指向不存在的 uuid）→ 线性回退全量返回（与主会话同语义）。
#[test]
#[serial]
fn load_sidechain_history_falls_back_on_broken_lineage() {
    let dir =
        std::env::temp_dir().join(format!("ava_bridges_sidechain_fork_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let lines = [
        r#"{"type":"user","uuid":"u0","message":{"role":"user","content":[{"type":"text","text":"开场"}]}}"#,
        r#"{"type":"user","uuid":"u1","parent_uuid":"ghost","message":{"role":"user","content":[{"type":"text","text":"续问"}]}}"#,
    ];
    let file = "named-broken-coder.jsonl";
    std::fs::write(dir.join(file), lines.join("\n")).unwrap();

    let out = load_sidechain_history(&dir, file).unwrap();
    let texts: Vec<&str> = out
        .iter()
        .map(|m| match m {
            AgentMessage::User(u) => match &u.content[0] {
                InputContentBlock::Text { text } => text.as_str(),
                _ => "",
            },
            _ => "",
        })
        .collect();
    assert_eq!(texts, vec!["开场", "续问"], "断链回退线性全量");
    let _ = std::fs::remove_dir_all(&dir);
}
