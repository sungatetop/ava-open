//! `sources` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use serde_json::json;
use serial_test::serial;

#[test]
#[serial]
fn start_output_content_semantics() {
    // 无 variables：inputs.content 覆盖 > config.content > 默认。
    assert_eq!(
        start_output(Some(&json!({"content": "cfg"})), &json!({})).unwrap(),
        json!({"content": "cfg", "__matched_port": "content"})
    );
    assert_eq!(
        start_output(Some(&json!({"content": "cfg"})), &json!({"content": "in"})).unwrap(),
        json!({"content": "in", "__matched_port": "content"})
    );
    assert_eq!(
        start_output(None, &json!({})).unwrap(),
        json!({"content": "Flow started", "__matched_port": "content"})
    );
}

#[test]
#[serial]
fn start_output_text_variables_and_content_fallback() {
    let cfg = json!({"variables": [
        {"name": "q", "label": "问题", "var_type": "text", "required": true},
        {"name": "note", "label": "备注", "var_type": "text", "required": false}
    ]});
    let out = start_output(Some(&cfg), &json!({"q": "你好"})).unwrap();
    assert_eq!(out["q"], json!("你好"));
    assert_eq!(out["note"], json!(""));
    // content 回退首个非空文本变量。
    assert_eq!(out["content"], json!("你好"));
    assert_eq!(out["__matched_port"], json!("content"));
    assert!(out.get("__images").is_none());
}

#[test]
#[serial]
fn start_output_required_text_missing_fails() {
    let cfg = json!({"variables": [
        {"name": "q", "label": "问题", "var_type": "text", "required": true}
    ]});
    assert!(start_output(Some(&cfg), &json!({})).is_err());
}

#[test]
#[serial]
fn start_output_text_type_mismatch_fails() {
    let cfg = json!({"variables": [
        {"name": "q", "label": "问题", "var_type": "text", "required": false}
    ]});
    assert!(start_output(Some(&cfg), &json!({"q": 42})).is_err());
}

#[test]
#[serial]
fn start_output_image_variable_collects_sys_images() {
    let dir = std::env::temp_dir().join(format!("ava_start_img_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let img = dir.join("pic.png");
    std::fs::write(&img, b"png").unwrap();
    let cfg = json!({"variables": [
        {"name": "photo", "label": "图片", "var_type": "image", "required": true}
    ]});
    let out = start_output(Some(&cfg), &json!({"photo": img.to_string_lossy()})).unwrap();
    assert_eq!(out["photo"], json!([img.to_string_lossy()]));
    assert_eq!(
        out["__images"],
        json!([{"name": "pic.png", "path": img.to_string_lossy(), "type": "image/png"}])
    );
    let _ = std::fs::remove_file(&img);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
#[serial]
fn start_output_image_mime_and_missing_validation() {
    let cfg = json!({"variables": [
        {"name": "photo", "label": "图片", "var_type": "image", "required": true}
    ]});
    // 必填缺失。
    assert!(start_output(Some(&cfg), &json!({})).is_err());
    // 路径不存在。
    assert!(start_output(Some(&cfg), &json!({"photo": "/nonexistent/a.png"})).is_err());
    // 非图像扩展名。
    assert!(start_output(Some(&cfg), &json!({"photo": "/tmp/a.txt"})).is_err());
}

#[test]
#[serial]
fn passthrough_output_upstream_wins() {
    let input = json!({"inputs": {"a": "上游"}, "__meta": {"nodes": {}}});
    let cfg = json!({"content": "配置"});
    assert_eq!(passthrough_output(input.clone(), Some(&cfg)), input);
}

#[test]
#[serial]
fn passthrough_output_falls_back_to_config_content() {
    let input = json!({"inputs": {}, "__meta": {"nodes": {}}});
    let cfg = json!({"content": "注入文本"});
    assert_eq!(
        passthrough_output(input.clone(), Some(&cfg)),
        json!("注入文本")
    );
    // 无 config / content 为 Null → 原样透传。
    assert_eq!(passthrough_output(input.clone(), None), input);
    assert_eq!(
        passthrough_output(input, Some(&json!({"content": null}))),
        json!({"inputs": {}, "__meta": {"nodes": {}}})
    );
}

#[test]
#[serial]
fn validate_image_value_checks_existence_and_mime() {
    let dir = std::env::temp_dir().join(format!("ava_validate_img_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let img = dir.join("pic.webp");
    std::fs::write(&img, b"w").unwrap();

    // 合法：单路径与路径数组；空串视为无图（对齐 Start 语义）。
    assert!(validate_image_value("v", &json!(img.to_string_lossy())).is_ok());
    assert!(validate_image_value("v", &json!([img.to_string_lossy()])).is_ok());
    assert!(validate_image_value("v", &json!("")).is_ok());
    // 路径不存在 / 白名单外（须真实存在才触达 MIME 检查）/ 类型不符。
    assert!(validate_image_value("v", &json!(dir.join("no.png").to_string_lossy())).is_err());
    let exe = dir.join("pic.exe");
    std::fs::write(&exe, b"x").unwrap();
    assert!(validate_image_value("v", &json!(exe.to_string_lossy())).is_err());
    assert!(validate_image_value("v", &json!(42)).is_err());
    assert!(validate_image_value("v", &json!(["a", 2])).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn image_mime_by_extension() {
    assert_eq!(image_mime("a.JPG"), Some("image/jpeg"));
    assert_eq!(image_mime("b.webp"), Some("image/webp"));
    assert_eq!(image_mime("c.pdf"), None);
    assert_eq!(image_mime("noext"), None);
}

#[test]
#[serial]
fn end_output_without_decls_keeps_plain_semantics() {
    // 无 __meta（未按 gather 形态传入）或无可用上游：维持 Flow ended 原语义。
    assert_eq!(
        end_output(None, &HashMap::new(), &json!({"x": 1})),
        json!("Flow ended")
    );
    assert_eq!(
        end_output(Some(&json!({})), &HashMap::new(), &json!({})),
        json!("Flow ended")
    );
    let empty_input = json!({"inputs": {}, "__meta": {"nodes": {}}});
    assert_eq!(
        end_output(None, &HashMap::new(), &empty_input),
        json!("Flow ended")
    );
}

#[test]
#[serial]
fn end_output_derives_single_object_upstream() {
    let input = json!({
        "inputs": {"data": {"text": "原文", "usage": {"total_tokens": 10}}},
        "__meta": {"nodes": {"agent_1": {"label": "智能体", "node_type": "agent"}}}
    });
    let pool = HashMap::from([(
        "agent_1".to_string(),
        json!({"text": "原文", "usage": {"total_tokens": 10}}),
    )]);
    assert_eq!(
        end_output(None, &pool, &input),
        json!({
            "output": input,
            "structured": {"text": "原文", "usage": {"total_tokens": 10}}
        })
    );
}

#[test]
#[serial]
fn end_output_derives_multiple_upstreams_keyed_by_source() {
    let input = json!({
        "inputs": {"data": {"text": "后者"}},
        "__meta": {"nodes": {
            "agent_1": {"label": "智能体", "node_type": "agent"},
            "agent_2": {"label": "智能体", "node_type": "agent"}
        }}
    });
    let pool = HashMap::from([
        ("agent_1".to_string(), json!({"text": "前者"})),
        ("agent_2".to_string(), json!({"text": "后者"})),
    ]);
    assert_eq!(
        end_output(None, &pool, &input),
        json!({
            "output": input,
            "structured": {"agent_1": {"text": "前者"}, "agent_2": {"text": "后者"}}
        })
    );
}

#[test]
#[serial]
fn end_output_derives_non_object_upstream_keyed_by_source() {
    let input = json!({
        "inputs": {"data": "纯文本"},
        "__meta": {"nodes": {"text_1": {"label": "文本输入", "node_type": "text_input"}}}
    });
    let pool = HashMap::from([("text_1".to_string(), json!("纯文本"))]);
    assert_eq!(
        end_output(None, &pool, &input),
        json!({"output": input, "structured": {"text_1": "纯文本"}})
    );
}

#[test]
#[serial]
fn end_output_ignores_upstream_missing_from_pool() {
    // 上游声明于 __meta 但输出未落池（失败/跳过）：不派生，维持原语义。
    let input = json!({
        "inputs": {},
        "__meta": {"nodes": {"ghost": {"label": "智能体", "node_type": "agent"}}}
    });
    assert_eq!(
        end_output(None, &HashMap::new(), &input),
        json!("Flow ended")
    );
}

#[test]
#[serial]
fn end_output_collects_declared_outputs_from_pool() {
    let pool = HashMap::from([
        (
            "agent_1".to_string(),
            json!({"structured": {"title": "标题"}}),
        ),
        ("start".to_string(), json!({"content": "你好"})),
    ]);
    let cfg = json!({"outputs": [
        {"name": "answer", "value_selector": ["agent_1", "structured", "title"]},
        {"name": "question", "value_selector": ["start", "content"]}
    ]});
    assert_eq!(
        end_output(Some(&cfg), &pool, &json!({"payload": 1})),
        json!({
            "output": {"payload": 1},
            "structured": {"answer": "标题", "question": "你好"}
        })
    );
}

#[test]
#[serial]
fn end_output_missing_selector_fills_null() {
    let cfg = json!({"outputs": [
        {"name": "ghost", "value_selector": ["ghost", "text"]}
    ]});
    assert_eq!(
        end_output(Some(&cfg), &HashMap::new(), &json!({})),
        json!({"output": {}, "structured": {"ghost": null}})
    );
}

#[test]
#[serial]
fn assign_value_constant_passthrough() {
    // 常量直通（字符串/数值/对象），缺省 Null。
    assert_eq!(
        assign_value(Some(&json!({"value": 42})), &HashMap::new()),
        json!(42)
    );
    assert_eq!(
        assign_value(Some(&json!({"value": {"k": "v"}})), &HashMap::new()),
        json!({"k": "v"})
    );
    assert_eq!(assign_value(None, &HashMap::new()), json!(null));
}

#[test]
#[serial]
fn assign_value_renders_graph_refs() {
    let pool = HashMap::from([
        ("start".to_string(), json!({"content": "你好"})),
        ("conversation".to_string(), json!({"count": 3})),
        ("env".to_string(), json!({"api_base": "http://x"})),
    ]);
    let cfg = json!({"value": "问：{{#start.content#}} 次数：{{#conversation.count#}} @ {{#env.api_base#}}"});
    assert_eq!(
        assign_value(Some(&cfg), &pool),
        json!("问：你好 次数：3 @ http://x")
    );
}

#[test]
#[serial]
fn aggregator_takes_first_non_null_in_order() {
    // sources 顺序优先：命中 a 的输出即返回（即使 b 也有值）。
    let pool = HashMap::from([
        ("a".to_string(), json!({"text": "分支A"})),
        ("b".to_string(), json!({"text": "分支B"})),
    ]);
    let cfg = json!({"sources": [["a", "text"], ["b", "text"]]});
    assert_eq!(
        aggregator_output(Some(&cfg), &pool),
        json!({"output": "分支A", "__matched_port": "output"})
    );
}

#[test]
#[serial]
fn aggregator_skips_missing_branches_and_null() {
    // 未执行的分支不在池中 / 显式 Null：跳过取下一个。
    let pool = HashMap::from([
        ("b".to_string(), json!({"text": Value::Null})),
        ("c".to_string(), json!({"text": "分支C"})),
    ]);
    let cfg = json!({"sources": [["a", "text"], ["b", "text"], ["c", "text"]]});
    assert_eq!(
        aggregator_output(Some(&cfg), &pool),
        json!({"output": "分支C", "__matched_port": "output"})
    );
}

#[test]
#[serial]
fn aggregator_no_hit_outputs_null() {
    // 无 sources / 全部未命中：输出 Null（不阻断执行）。
    assert_eq!(
        aggregator_output(None, &HashMap::new()),
        json!({"output": null, "__matched_port": "output"})
    );
    let cfg = json!({"sources": [["ghost", "text"]]});
    assert_eq!(
        aggregator_output(Some(&cfg), &HashMap::new()),
        json!({"output": null, "__matched_port": "output"})
    );
}

#[test]
#[serial]
fn aggregator_resolves_nested_selector_path() {
    // 结构化输出引用（{{#node.structured.name#}} 语义）：多段路径下钻。
    let pool = HashMap::from([(
        "agent_1".to_string(),
        json!({"structured": {"title": "标题"}}),
    )]);
    let cfg = json!({"sources": [["agent_1", "structured", "title"]]});
    assert_eq!(
        aggregator_output(Some(&cfg), &pool),
        json!({"output": "标题", "__matched_port": "output"})
    );
}
