#![allow(deprecated)]
//! `transcript` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::json;

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_tr_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn project_dir_is_deterministic_and_isolates_workspaces() {
    let a = Path::new("/tmp/proj-one");
    let b = Path::new("/tmp/proj-two");
    let p1 = project_dir_for(a);
    let p2 = project_dir_for(a);
    let p3 = project_dir_for(b);
    assert_eq!(p1, p2);
    assert_ne!(p1, p3);
    // dsh 兼容可读键：`--` 包裹、分隔符折叠、空格转义。
    assert_eq!(p1, "--tmp-proj-one--");
    assert_eq!(p3, "--tmp-proj-two--");
}

#[test]
fn butler_store_lands_in_reserved_project_dir() {
    let dir = tmpdir("butler_store");
    let store = SessionStore::butler(&dir).unwrap();
    // transcript 落保留目录 `projects/_butler/`，不参与工作区指纹哈希。
    assert_eq!(store.store_dir, dir.join("projects").join(BUTLER_PROJECT_DIR));
    // 虚拟工作空间根固定为 <data_dir>/butler（跨工作空间，create 与懒恢复
    // 两条路径确定性一致）。
    assert_eq!(store.workspace_root, dir.join("butler"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归（UX 报告缺陷⑥）：Windows `canonicalize` 产物为 verbatim 形式
/// （`\\?\C:\dir`），会话元数据 workspace_path 以此回流 UI 时与用户输入不一致。
/// canonical_workspace_root 必须剥离 verbatim 前缀，落盘与展示均为可读形态；
/// 路径不存在时回退输入原样（同样不引入 verbatim）。
#[test]
fn canonical_workspace_root_strips_verbatim_prefix() {
    let dir = tmpdir("canon_ws");
    let canon = canonical_workspace_root(&dir);
    // 真实目录 canonicalize 后不得残留 verbatim 前缀（CI temp_dir 可能含 8.3
    // 短名，canonicalize 会展开，故不断言与输入逐字符相等，只断言无前缀且有效）。
    let canon_str = canon.to_string_lossy();
    assert!(!canon_str.starts_with(r"\\?\"), "verbatim 前缀必须剥离: {canon_str}");
    assert!(canon.is_absolute() && canon.exists());
    // 不存在的路径走回退分支，保持输入原样。
    let missing = dir.join("no-such-sub");
    assert_eq!(canonical_workspace_root(&missing), missing);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn project_key_matches_dsh_reference_behavior() {
    // Windows 盘符 + 分隔符折叠（与 dsh 磁盘样例一致）。
    assert_eq!(project_key(r"C:\workspace\demo"), "--C-workspace-demo--");
    assert_eq!(project_key("C:/workspace/demo"), "--C-workspace-demo--");
    // 连续分隔符折叠为单个 -。
    assert_eq!(project_key("a//b\\\\c::d"), "--a-b-c-d--");
    // 非安全字符按 UTF-16 码元大写十六进制转义（空格 → ~0020）。
    assert_eq!(project_key("/tmp/proj one"), "--tmp-proj~0020one--");
    assert_eq!(project_key("héllo"), "--h~00E9llo--");
    // 非 BMP 字符按代理对逐码元转义。
    assert_eq!(project_key("a😀"), "--a~D83D~DE00--");
    // 首部分隔符剥离；全分隔符回退 root。
    assert_eq!(project_key("/leading"), "--leading--");
    assert_eq!(project_key("///"), "--root--");
    // 安全字符（. _ - 数字字母）原样保留。
    assert_eq!(project_key("my-app_v2.5"), "--my-app_v2.5--");
    // verbatim 前缀在 project_dir_for 层剥离（canonicalize 产物对齐用户可见路径）；
    // 纯函数 project_key 不做剥离（与 dsh 逐行为一致）。
    assert_eq!(project_key(r"\\?\C:\workspace\demo"), "--~003F-C-workspace-demo--");
    assert_eq!(project_dir_for(Path::new(r"\\?\C:\workspace\demo")), "--C-workspace-demo--");
    assert_eq!(
        project_dir_for(Path::new(r"\\?\UNC\server\share\demo")),
        "--server-share-demo--"
    );
}

/// 读取兼容层 golden 测试（RFC A-7 §4 + §6 门禁 3）：不重写历史 JSONL，
/// 旧格式行反序列化语义逐字段不变——新字段落盘侧一律 `#[serde(default)]`，
/// 读取侧按字段存在性自然分派（缺失 → None / 空 Vec），无显式版本号。
#[test]
fn read_legacy_jsonl_field_semantics_unchanged() {
    // 各时代样例（按字段增量演进排列）：
    // 行1 最早格式：仅 type + message（无 uuid/parent_uuid/任何扩展字段）。
    // 行2 加 uuid/parent_uuid：现行血缘格式。
    // 行3 tool_result 旧落盘：ToolResult 块无 images 字段（default 空 Vec）。
    // 行4 result 元条目：无 context_usage（default None）。
    let legacy = [
        r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"hi"}]}}"#,
        r#"{"type":"assistant","uuid":"a1","parent_uuid":"u0","message":{"role":"assistant","content":[{"type":"text","text":"ok"}]}}"#,
        r#"{"type":"assistant","uuid":"t1","parent_uuid":"a1","message":{"role":"tool","content":[{"type":"tool_result","tool_use_id":"tu1","content":"result body","is_error":false}]}}"#,
        r#"{"type":"result","subtype":"success","result":"done"}"#,
    ];
    let dir = tmpdir("golden_legacy");
    let path = dir.join("legacy.jsonl");
    fs::write(&path, legacy.join("\n")).unwrap();
    let items = read_items(&path).unwrap();
    assert_eq!(items.len(), 4);
    // 行1：扩展字段全部缺失 → None（旧数据语义不变）。
    assert_eq!(items[0].uuid, None);
    assert_eq!(items[0].parent_uuid, None);
    assert_eq!(items[0].is_meta, None);
    assert_eq!(items[0].agent_name, None);
    assert_eq!(items[0].context_usage, None);
    assert_eq!(items[0].session_id, None);
    let msg = items[0].message.as_ref().unwrap();
    assert_eq!(msg.role, TranscriptRole::User);
    assert!(
        matches!(&msg.content[..], [TranscriptBlock::Text { text }] if text == "hi"),
        "行1 content 应为单 Text 块，实际 {:?}",
        msg.content
    );
    // 行2：uuid/parent_uuid 原样保留（血缘链不断）。
    assert_eq!(items[1].uuid.as_deref(), Some("a1"));
    assert_eq!(items[1].parent_uuid.as_deref(), Some("u0"));
    // 行3：ToolResult 缺 images → default 空 Vec（媒体语义 = 无图，非错误）。
    let msg = items[2].message.as_ref().unwrap();
    assert_eq!(msg.role, TranscriptRole::Tool);
    assert!(
        matches!(
            &msg.content[..],
            [TranscriptBlock::ToolResult { tool_use_id, content, is_error, images, .. }]
                if tool_use_id == "tu1" && content == "result body" && !is_error && images.is_empty()
        ),
        "行3 content 应为无 images 的 ToolResult 块，实际 {:?}",
        msg.content
    );
    // 行4：result 元条目——message 缺失为 None、result/subtype 原样保留、
    // context_usage 缺失为 None（服务端按「无快照」回退实时值）。
    assert!(items[3].message.is_none());
    assert_eq!(items[3].result.as_deref(), Some("done"));
    assert_eq!(items[3].subtype.as_deref(), Some("success"));
    assert_eq!(items[3].context_usage, None);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn session_roundtrips_to_jsonl_with_landline() {
    let dir = tmpdir("roundtrip");
    let ws = Path::new("/tmp/rt-project");
    let store = SessionStore::new(&dir, ws).unwrap();

    let mut s = store.session(false).unwrap();
    s.append_user(&next_uuid(), "hello").unwrap();
    let assistant_uuid = s
        .append_assistant(&next_uuid(), "hi", "", &[("t1".into(), "ReadFile".into(), json!({"path":"a.txt"}))])
        .unwrap();
    s.append_tool_result(&next_uuid(), "t1", "ReadFile", "content".to_string(), false, Some(&assistant_uuid))
        .unwrap();
    s.append_result(&next_uuid(), "done").unwrap();

    let items = read_items(&s.path).unwrap();
    assert_eq!(items.len(), 4);
    assert_eq!(items[0].item_type, "user");
    assert_eq!(items[1].item_type, "assistant");
    assert_eq!(items[2].message.as_ref().unwrap().role, TranscriptRole::Tool);
    assert_eq!(items[3].item_type, "result");
    // tool_use 参数被保留（首个块为文本，tool_use 在其后）。
    let blocks = items[1].message.as_ref().unwrap().content.clone();
    assert!(matches!(&blocks[1], TranscriptBlock::ToolUse { name, .. } if name == "ReadFile"));
    // 血缘链。
    assert_eq!(items[1].parent_uuid, items[0].uuid);
    assert_eq!(items[2].parent_uuid, items[1].uuid);
}

/// result item 的 subtype 按 `result` 终态推导成功/失败大类：
/// `completed` → `success`，其余（`model_error` / `interrupted` 等）→ `error`。
#[test]
fn result_subtype_derives_from_terminal_status() {
    let dir = tmpdir("result_subtype");
    let ws = Path::new("/tmp/subtype-project");
    let store = SessionStore::new(&dir, ws).unwrap();

    let mut s = store.session(false).unwrap();
    s.append_result(&next_uuid(), "completed").unwrap();
    s.append_result(&next_uuid(), "model_error").unwrap();
    s.append_result(&next_uuid(), "interrupted").unwrap();

    let items = read_items(&s.path).unwrap();
    assert_eq!(items[0].result.as_deref(), Some("completed"));
    assert_eq!(items[0].subtype.as_deref(), Some("success"));
    assert_eq!(items[1].result.as_deref(), Some("model_error"));
    assert_eq!(items[1].subtype.as_deref(), Some("error"));
    assert_eq!(items[2].result.as_deref(), Some("interrupted"));
    assert_eq!(items[2].subtype.as_deref(), Some("error"));
    let _ = fs::remove_dir_all(&dir);
}

/// 模型错误详情随 `model_error` result item 落盘（对齐 claude-code `errors[]`）：
/// error 随行可回读；`completed` 终态与未携带错误的旧格式行均无 error 字段
/// （skip_serializing_if 保证行紧凑、serde default 保证向后兼容）。
#[test]
fn result_error_field_roundtrip_and_legacy_compat() {
    let dir = tmpdir("result_error");
    let ws = Path::new("/tmp/result-error-project");
    let store = SessionStore::new(&dir, ws).unwrap();

    let mut s = store.session(false).unwrap();
    s.append_result_with_usage(&next_uuid(), "model_error", None, Some("input 251905 + output 4096 > 256000"))
        .unwrap();
    s.append_result(&next_uuid(), "completed").unwrap();

    let items = read_items(&s.path).unwrap();
    assert_eq!(
        items[0].error.as_deref(),
        Some("input 251905 + output 4096 > 256000")
    );
    assert_eq!(items[1].error, None);

    // 旧格式行（无 error 字段）反序列化回退 None。
    let legacy: TranscriptItem =
        serde_json::from_str(r#"{"type":"result","result":"model_error","subtype":"error"}"#)
            .unwrap();
    assert_eq!(legacy.error, None);

    // 非错误终态不序列化 error 字段（行紧凑）。
    let line = item_to_line(&items[1]).unwrap();
    assert!(!line.contains("\"error\""), "completed 终态不应带 error 字段: {line}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn tool_result_images_roundtrip_and_legacy_compat() {
    // 新落盘：图片结构化进 images 字段，content 仅文本。
    let item = TranscriptItem {
        item_type: "assistant".into(),
        uuid: Some("u1".into()),
        parent_uuid: None,
        message: Some(TranscriptMessage {
            role: TranscriptRole::Tool,
            content: vec![TranscriptBlock::ToolResult {
                tool_use_id: "t1".into(),
                content: "截图如下".into(),
                is_error: false,
                images: vec!["data:image/png;base64,QUJD".into()],
                added_tool_names: vec!["ViewImage".into()],
            }],
            source: None,
        }),
        result: None,
        subtype: None,
        is_meta: Some(false),
        session_id: Some("s1".into()),
        agent_name: None,
        context_usage: None,
        error: None,
        ts_ms: None,
    };
    let line = item_to_line(&item).unwrap();
    assert!(line.contains("\"images\""));
    assert!(line.contains("\"added_tool_names\""), "引入工具名应落盘: {line}");
    let parsed: TranscriptItem = serde_json::from_str(&line).unwrap();
    let TranscriptBlock::ToolResult { content, images, added_tool_names, .. } =
        &parsed.message.as_ref().unwrap().content[0]
    else {
        panic!("expected ToolResult block");
    };
    assert_eq!(content, "截图如下");
    assert_eq!(images, &vec!["data:image/png;base64,QUJD".to_string()]);
    assert_eq!(added_tool_names, &vec!["ViewImage".to_string()]);

    // 旧文件（无 images/added_tool_names 字段）：反序列化缺省为空，零行为变化。
    let legacy = r#"{"type":"assistant","uuid":"u2","message":{"role":"tool","content":[{"type":"tool_result","tool_use_id":"t2","content":"plain","is_error":false}]}}"#;
    let parsed: TranscriptItem = serde_json::from_str(legacy).unwrap();
    let TranscriptBlock::ToolResult { images, added_tool_names, .. } =
        &parsed.message.as_ref().unwrap().content[0]
    else {
        panic!("expected ToolResult block");
    };
    assert!(images.is_empty());
    assert!(added_tool_names.is_empty());
}

/// ts_ms 打点契约：append 唯一入口对未打点 item 统一盖时间；已带时间的 item
/// （fork 克隆等既有事件）保留原值；旧格式（无 ts_ms 字段）反序列化为 None。
#[test]
fn ts_ms_stamps_on_append_and_preserves_existing() {
    let dir = tmpdir("ts_ms_stamp");
    let ws = Path::new("/tmp/ts-project");
    let store = SessionStore::new(&dir, ws).unwrap();

    let mut s = store.session(false).unwrap();
    s.append_user(&next_uuid(), "q").unwrap();
    let items = read_items(&s.path).unwrap();
    let stamped = items[0].ts_ms.expect("append 应统一打点 ts_ms");
    assert!(stamped > 0);

    // fork 克隆路径：已带时间的 item 经 append 保留原值（历史事件时间不漂移）。
    let mut s2 = store.session(false).unwrap();
    let cloned = TranscriptItem { ts_ms: Some(12345), ..items[0].clone() };
    s2.append(cloned).unwrap();
    let cloned_items = read_items(&s2.path).unwrap();
    assert_eq!(cloned_items[0].ts_ms, Some(12345));

    // 旧格式：无 ts_ms 字段 → None（向后兼容）。
    let legacy: TranscriptItem = serde_json::from_str(
        r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"hi"}]}}"#,
    )
    .unwrap();
    assert_eq!(legacy.ts_ms, None);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn store_lists_and_loads_latest() {
    let dir = tmpdir("latest");
    let ws = Path::new("/tmp/lt-project");
    let store = SessionStore::new(&dir, ws).unwrap();

    let mut s1 = store.session(false).unwrap();
    s1.append_user(&next_uuid(), "first").unwrap();
    let mut s2 = store.session(false).unwrap();
    s2.append_user(&next_uuid(), "second").unwrap();

    let ids = store.list_ids().unwrap();
    assert_eq!(ids.len(), 2);
    let latest = store.latest().unwrap().unwrap();
    assert_eq!(latest.session_id, s2.session_id);

    // 恢复：resume=true 应加载最新会话而非新建。
    let resumed = store.session(true).unwrap();
    assert_eq!(resumed.session_id, s2.session_id);
    assert_eq!(resumed.items.len(), 1);
}

#[test]
fn tail_is_retriable_error_three_states() {
    let dir = tmpdir("retry_tail");
    let ws = Path::new("/tmp/retry-project");
    let store = SessionStore::new(&dir, ws).unwrap();

    // 尾部为错误 notice（result 元条目跳过）→ true。
    let mut s = store.session(false).unwrap();
    s.append_user(&next_uuid(), "hello").unwrap();
    s.append_notice(&next_uuid(), "error", "boom").unwrap();
    s.append_result(&next_uuid(), "model_error").unwrap();
    assert!(s.tail_is_retriable_error());

    // 错误后换模型（model_switch 穿透）→ 仍可重试。
    s.append_notice(&next_uuid(), "model_switch", "DeepSeek-V4").unwrap();
    assert!(s.tail_is_retriable_error());

    // 错误后已有新 assistant 内容 → false。
    s.append_assistant(&next_uuid(), "recovered", "", &[]).unwrap();
    assert!(!s.tail_is_retriable_error());

    // 压缩终态 notice（非 error）在尾部 → false；空会话 → false。
    let mut s2 = store.session(false).unwrap();
    s2.append_notice(&next_uuid(), "compacted", "stage=auto").unwrap();
    assert!(!s2.tail_is_retriable_error());
    let s3 = store.session(false).unwrap();
    assert!(!s3.tail_is_retriable_error());
}

#[test]
fn append_request_context_lands_json_notice() {
    let dir = tmpdir("request_context");
    let ws = Path::new("/tmp/window-project");
    let store = SessionStore::new(&dir, ws).unwrap();

    let mut s = store.session(false).unwrap();
    s.append_request_context(&next_uuid(), "local", "Qwen3.8-27B", 131_072, "explicit").unwrap();

    let notice = s
        .items
        .iter()
        .find(|i| i.subtype.as_deref() == Some("request_context"))
        .expect("应存在 request_context notice");
    assert_eq!(notice.item_type, "notice");
    let TranscriptBlock::Text { text } = &notice.message.as_ref().unwrap().content[0] else {
        panic!("notice 应为文本块");
    };
    let payload: serde_json::Value = serde_json::from_str(text).expect("payload 应为 JSON");
    assert_eq!(
        payload,
        serde_json::json!({
            "provider": "local",
            "model": "Qwen3.8-27B",
            "context_window": 131_072,
            "source": "explicit",
        })
    );
}

#[test]
fn retry_anchor_skips_meta_user_items() {
    let dir = tmpdir("retry_anchor");
    let ws = Path::new("/tmp/retry-project");
    let store = SessionStore::new(&dir, ws).unwrap();

    // 空会话 → 无回拨锚点。
    let mut s = store.session(false).unwrap();
    assert_eq!(s.last_non_meta_user_uuid(), None);
    let user_uuid = s.append_user(&next_uuid(), "hello").unwrap();
    assert_eq!(s.last_non_meta_user_uuid().as_deref(), Some(user_uuid.as_str()));

    // meta 用户条目（goal 续跑）不作为回拨锚点。
    s.append_user_meta(&next_uuid(), "goal continuation").unwrap();
    assert_eq!(s.last_non_meta_user_uuid().as_deref(), Some(user_uuid.as_str()));
}

#[test]
fn tail_is_retriable_error_matches_result_terminal() {
    let dir = tmpdir("retriable_tail");
    let ws = Path::new("/tmp/retriable-tail-project");
    let store = SessionStore::new(&dir, ws).unwrap();

    // 空会话 / 正常完成轮（result=success）→ 不可重试。
    let mut s = store.session(false).unwrap();
    assert!(!s.tail_is_retriable_error());
    s.append_user(&next_uuid(), "hello").unwrap();
    s.append_assistant(&next_uuid(), "answer", "", &[]).unwrap();
    s.append_result(&next_uuid(), "completed").unwrap();
    assert!(!s.tail_is_retriable_error());

    // model_error 终态（run 收尾权威落盘形态）→ 可重试。
    s.append_result(&next_uuid(), "model_error").unwrap();
    assert!(s.tail_is_retriable_error());

    // 用户中断 / 容量收口（subtype 同为 error 大类，但精确终态不可重试）。
    let mut s2 = store.session(false).unwrap();
    s2.append_user(&next_uuid(), "hello").unwrap();
    s2.append_result(&next_uuid(), "interrupted").unwrap();
    assert!(!s2.tail_is_retriable_error());
    s2.append_result(&next_uuid(), "max_turns_exceeded").unwrap();
    assert!(!s2.tail_is_retriable_error());

    // 错误后已有新内容（user 消息接在错误后）→ 不可重试。
    s.append_user(&next_uuid(), "next question").unwrap();
    assert!(!s.tail_is_retriable_error());
}

#[test]
fn rewind_leaf_branches_lineage_without_rewrite() {
    let dir = tmpdir("rewind");
    let ws = Path::new("/tmp/rewind-project");
    let store = SessionStore::new(&dir, ws).unwrap();

    let mut s = store.session(false).unwrap();
    let user_uuid = s.append_user(&next_uuid(), "hello").unwrap();
    s.append_assistant(&next_uuid(), "old answer", "", &[]).unwrap();
    let old_result = s.append_result(&next_uuid(), "success").unwrap();
    assert_eq!(s.items.len(), 3);

    // 回拨叶子指针到锚点：items 不动（append-only），仅 last_uuid 收敛。
    s.rewind_leaf(&user_uuid).unwrap();
    assert_eq!(s.items.len(), 3);
    assert_eq!(s.last_uuid.as_deref(), Some(user_uuid.as_str()));

    // 续写即分叉：新 item 的 parent 指向锚点，与旧回答平级。
    let new_answer = s.append_assistant(&next_uuid(), "new answer", "", &[]).unwrap();
    assert_eq!(s.items[3].parent_uuid.as_deref(), Some(user_uuid.as_str()));

    // 血缘树：锚点分叉出两条链，各自沿 parent 回走互不串线。
    let leaves = s.leaf_uuids();
    assert!(leaves.contains(&old_result));
    assert!(leaves.contains(&new_answer));
    let old_chain = s.chain_from_leaf(&old_result);
    let new_chain = s.chain_from_leaf(&new_answer);
    assert_eq!(old_chain.len(), 3);
    assert_eq!(new_chain.len(), 2);
    assert_eq!(old_chain[0].uuid.as_deref(), Some(user_uuid.as_str()));
    assert_eq!(new_chain[0].uuid.as_deref(), Some(user_uuid.as_str()));

    // 锚点不存在 → 报错。
    assert!(s.rewind_leaf("nonexistent").is_err());
}

#[test]
fn chain_from_leaf_rebuilds_lineage_in_order() {
    let dir = tmpdir("chain");
    let ws = Path::new("/tmp/ch-project");
    let store = SessionStore::new(&dir, ws).unwrap();

    let mut s = store.session(false).unwrap();
    s.append_user(&next_uuid(), "q1").unwrap();
    let assistant = s
        .append_assistant(&next_uuid(), "a1", "", &[("t1".into(), "ReadFile".into(), json!({"path":"a"}))])
        .unwrap();
    // 工具结果 parent 指向源 assistant（并行/串行均归位到发起调用的 assistant 之后）。
    s.append_tool_result(&next_uuid(), "t1", "ReadFile", "content".to_string(), false, Some(&assistant))
        .unwrap();
    let last = s.append_result(&next_uuid(), "done").unwrap();

    // 叶子：result 无子节点。
    let leaves = s.leaf_uuids();
    assert!(leaves.contains(&last));

    // 从 result 叶子沿 parent_uuid 回走 → 根到叶子的完整链。
    let chain = s.chain_from_leaf(&last);
    assert_eq!(chain.len(), 4);
    assert_eq!(chain[0].item_type, "user");
    assert_eq!(chain[1].item_type, "assistant");
    assert_eq!(chain[2].message.as_ref().unwrap().role, TranscriptRole::Tool);
    assert_eq!(chain[3].item_type, "result");
    // 血缘顺序：result → tool_result → assistant → user。
    assert_eq!(chain[3].parent_uuid.as_deref(), chain[2].uuid.as_deref());
    assert_eq!(chain[2].parent_uuid.as_deref(), chain[1].uuid.as_deref());
    assert_eq!(chain[1].parent_uuid.as_deref(), chain[0].uuid.as_deref());
}

#[test]
fn append_user_meta_marks_is_meta_and_roundtrips() {
    let dir = tmpdir("user_meta");
    let ws = Path::new("/tmp/um-project");
    let store = SessionStore::new(&dir, ws).unwrap();

    let mut s = store.session(false).unwrap();
    s.append_user(&next_uuid(), "原始输入").unwrap();
    s.append_user_meta(&next_uuid(), "MANDATORY ROUTING RULE").unwrap();

    let items = read_items(&s.path).unwrap();
    assert_eq!(items.len(), 2);
    // 原始用户消息不带 meta 标记。
    assert_eq!(items[0].item_type, "user");
    assert_eq!(items[0].is_meta, None);
    // meta 用户消息：类型仍为 user（模型上下文可见），但带 is_meta 标记（展示侧过滤）。
    assert_eq!(items[1].item_type, "user");
    assert_eq!(items[1].is_meta, Some(true));
    let msg = items[1].message.as_ref().unwrap();
    assert_eq!(msg.role, TranscriptRole::User);
    assert!(
        matches!(&msg.content[0], TranscriptBlock::Text { text } if text == "MANDATORY ROUTING RULE")
    );
    // 血缘链连续。
    assert_eq!(items[1].parent_uuid, items[0].uuid);
}

#[test]
fn append_user_stamps_agent_name_and_roundtrips() {
    let dir = tmpdir("agent_name");
    let ws = Path::new("/tmp/an-project");
    let store = SessionStore::new(&dir, ws).unwrap();

    let mut s = store.session(false).unwrap();
    s.append_user_with_attachments(&next_uuid(), "第一轮", &[], Some("AI算法工程师"), /* source */ None).unwrap();
    s.append_user(&next_uuid(), "第二轮").unwrap();

    let items = read_items(&s.path).unwrap();
    assert_eq!(items.len(), 2);
    // 第一轮：身份随落盘定格，JSONL 往返保留。
    assert_eq!(items[0].agent_name.as_deref(), Some("AI算法工程师"));
    // 第二轮：未传名（主智能体/无绑定）不序列化，读回为 None。
    assert_eq!(items[1].agent_name, None);
}

/// 外部固定 id 的 load-or-create：建档 + 幂等续写（血缘链跨实例延续）。
#[test]
fn open_or_start_creates_then_resumes_fixed_id_session() {
    let dir = tmpdir("open_or_start");
    let ws = Path::new("/tmp/oos-project");

    // 首次：以固定 id 建档（文件懒创建，首次 append 落盘）。
    let mut s1 = Session::open_or_start(&dir, ws, "named-ab12-coder").unwrap();
    assert_eq!(s1.session_id, "named-ab12-coder");
    assert!(s1.items.is_empty());
    let u1 = s1.append_user(&next_uuid(), "第一轮").unwrap();
    drop(s1);

    // 复用：同 id 重新打开，血缘链延续。
    let mut s2 = Session::open_or_start(&dir, ws, "named-ab12-coder").unwrap();
    assert_eq!(s2.session_id, "named-ab12-coder");
    assert_eq!(s2.items.len(), 1);
    s2.append_user(&next_uuid(), "第二轮").unwrap();

    let items = read_items(&s2.path).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[1].parent_uuid.as_deref(), Some(u1.as_str()));
    let _ = fs::remove_dir_all(&dir);
}

/// 外部 id 的路径安全约束：拒绝空 id / 路径分隔符 / `..` 逃逸。
#[test]
fn open_or_start_rejects_unsafe_session_id() {
    let dir = tmpdir("open_or_start_bad");
    let ws = Path::new("/tmp/oos-bad");
    for bad in ["", "..", "../esc", "a/b", "a\\b", "C:evil"] {
        assert!(
            Session::open_or_start(&dir, ws, bad).is_err(),
            "应拒绝非法会话 id: {bad:?}"
        );
    }
    // 合法 id 可建档。
    assert!(Session::open_or_start(&dir, ws, "named-ab12-coder").is_ok());
    let _ = fs::remove_dir_all(&dir);
}
