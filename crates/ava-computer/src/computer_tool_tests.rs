//! `computer_tool` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::input_gap::IdleProbe;
use ava_harness::tool::ToolProgressFn;
use ava_providers::types::ToolCall;
use tokio_util::sync::CancellationToken;

/// 测试辅助：经 `AgentTool::execute` 执行，取错误文本。
async fn exec_err(tool: &ComputerTool, args: Value) -> String {
    let call = ToolCall {
        id: "t".into(),
        name: tool.definition().name,
        arguments: args,
    };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}) as ToolProgressFn)
        .await
        .expect_err("expected failure")
        .message
}

#[test]
fn finalize_result_passes_image_block_through() {
    // 截图结果为标准图片块：顶层直出（含 saved_to 等附加字段不阻断识别），
    // 引擎提取多模态输入、前端 detectMedia 内联渲染。
    let block = json!({
        "type": "image",
        "source": { "type": "base64", "media_type": "image/jpeg", "data": "AAAA" },
        "width": 1920,
        "height": 1080,
        "saved_to": "C:/cache/ava/screens/screenshot_20260910.jpg",
    });
    assert_eq!(ComputerTool::finalize_result(block.clone()), block);
}

#[test]
fn finalize_result_wraps_domain_payload() {
    // 非媒体动作结果保留 {ok, data} 信封（历史形态）。
    assert_eq!(
        ComputerTool::finalize_result(json!({ "message": "Left click performed" })),
        json!({ "ok": true, "data": { "message": "Left click performed" } })
    );
}

#[test]
fn small_windows_are_upscaled_for_vision() {
    // P2-3：任一维度低于阈值的小窗需要 2x 放大后再送入视觉模型。
    assert!(needs_vision_upscale(336, 541));
    assert!(needs_vision_upscale(1000, 500));
    assert!(!needs_vision_upscale(800, 600));
    assert!(!needs_vision_upscale(1920, 1080));
}

#[tokio::test]
async fn system_input_disabled_rejects_keyboard_actions() {
    // ADR-002 D2：门控关闭时每个键鼠类 action 都返回结构化错误并指引 UiAction。
    let tool = ComputerTool::new(std::env::temp_dir())
        .with_system_input_gate(Arc::new(|| false));
    for action in [
        "key",
        "type",
        "mouse_move",
        "left_click",
        "left_click_drag",
        "right_click",
        "middle_click",
        "double_click",
        "scroll",
    ] {
        let err = exec_err(&tool, json!({ "action": action })).await;
        assert!(err.starts_with("SYSTEM_INPUT_DISABLED"), "{action}: {err}");
        assert!(err.contains("UiAction"), "{action}: {err}");
    }
}

#[tokio::test]
async fn system_input_disabled_allows_cursor_position() {
    // ADR-002 D2 修订：cursor_position 只读光标位置、不注入输入，不受门控影响。
    // 无桌面会话下 enigo 初始化可能失败，但错误不得是 SYSTEM_INPUT_DISABLED。
    let tool = ComputerTool::new(std::env::temp_dir())
        .with_system_input_gate(Arc::new(|| false));
    let call = ToolCall {
        id: "t".into(),
        name: tool.definition().name,
        arguments: json!({ "action": "cursor_position" }),
    };
    let outcome = tool
        .execute(&call, &CancellationToken::new(), Arc::new(|_| {}) as ToolProgressFn)
        .await;
    if let Err(failure) = outcome {
        assert!(
            !failure.message.starts_with("SYSTEM_INPUT_DISABLED"),
            "cursor_position must not be gated: {}",
            failure.message
        );
    }
}

#[tokio::test]
async fn system_input_disabled_allows_wait() {
    // ADR-002 D3：等待（只读、无输入注入）不受门控影响。
    let tool = ComputerTool::new(std::env::temp_dir())
        .with_system_input_gate(Arc::new(|| false));
    let result = tool
        .execute(
            &ToolCall {
                id: "t".into(),
                name: "computer".into(),
                arguments: json!({ "action": "wait", "ms": 1 }),
            },
            &CancellationToken::new(),
            Arc::new(|_| {}) as ToolProgressFn,
        )
        .await
        .expect("wait must pass when system input is disabled");
    assert_eq!(result.details["ok"], json!(true));
}

#[tokio::test]
async fn system_input_enabled_does_not_block_wait() {
    // 门控开启时同样放行等待；键鼠路径继续走原有实现。
    let tool = ComputerTool::new(std::env::temp_dir())
        .with_system_input_gate(Arc::new(|| true));
    let result = tool
        .execute(
            &ToolCall {
                id: "t".into(),
                name: "computer".into(),
                arguments: json!({ "action": "wait", "ms": 1 }),
            },
            &CancellationToken::new(),
            Arc::new(|_| {}) as ToolProgressFn,
        )
        .await
        .expect("wait must pass");
    assert_eq!(result.details["ok"], json!(true));
}

/// mock 空闲探测 + 调用计数（验证某条路径是否真的询问了用户活动）。
fn counting_probe(idle: u64) -> (IdleProbe, Arc<std::sync::atomic::AtomicUsize>) {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let probe: IdleProbe = Arc::new(move || {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Some(idle)
    });
    (probe, calls)
}

#[tokio::test]
async fn active_user_blocks_injection_with_user_active() {
    // ADR-006 D4：用户持续活跃 → 键鼠注入前超时返回 USER_ACTIVE，不触碰 enigo。
    let (probe, _calls) = counting_probe(10);
    let tool = ComputerTool::new(std::env::temp_dir()).with_input_gap(
        InputGap::new().with_probe(probe).with_timings(800, 40, 10),
    );
    let err = exec_err(&tool, json!({ "action": "left_click" })).await;
    assert!(err.starts_with("USER_ACTIVE:"), "err: {err}");
}

#[tokio::test]
async fn quiet_user_passes_input_gap() {
    // 已静默 → 立即放行，进入真实注入路径。用 `key` 配一个不存在的键名：
    // input gap 在 parse_key 之前执行，因此探测会被调用，但不会真的注入任何按键，
    // 测试不依赖桌面会话是否存在。
    let (probe, calls) = counting_probe(5_000);
    let tool = ComputerTool::new(std::env::temp_dir()).with_input_gap(
        InputGap::new().with_probe(probe).with_timings(800, 40, 10),
    );
    let err = exec_err(&tool, json!({ "action": "key", "key": "no_such_key" })).await;
    assert!(!err.starts_with("USER_ACTIVE:"), "err: {err}");
    assert!(err.contains("Unsupported key"), "err: {err}");
    assert!(calls.load(std::sync::atomic::Ordering::SeqCst) >= 1);
}

#[tokio::test]
async fn wait_and_screenshot_skip_input_gap() {
    // ADR-006 D3：只读动作不等待用户静默（不询问探测）。
    let (probe, calls) = counting_probe(10);
    let tool = ComputerTool::new(std::env::temp_dir()).with_input_gap(
        InputGap::new().with_probe(probe).with_timings(800, 40, 10),
    );
    let result = tool
        .execute(
            &ToolCall {
                id: "t".into(),
                name: "computer".into(),
                arguments: json!({ "action": "wait", "ms": 1 }),
            },
            &CancellationToken::new(),
            Arc::new(|_| {}) as ToolProgressFn,
        )
        .await
        .expect("wait must not be blocked by input gap");
    assert_eq!(result.details["ok"], json!(true));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[tokio::test]
async fn disabled_system_input_short_circuits_before_input_gap() {
    // 门控关闭时先返回 SYSTEM_INPUT_DISABLED，不必等用户静默。
    let (probe, calls) = counting_probe(10);
    let tool = ComputerTool::new(std::env::temp_dir())
        .with_system_input_gate(Arc::new(|| false))
        .with_input_gap(InputGap::new().with_probe(probe).with_timings(800, 40, 10));
    let err = exec_err(&tool, json!({ "action": "left_click" })).await;
    assert!(err.starts_with("SYSTEM_INPUT_DISABLED"), "err: {err}");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn parse_key_accepts_letters_digits_and_function_keys() {
    // ADR-009 D4：补齐字母、数字、功能键、编辑键与数字键盘键。
    // 字母/数字以跨平台 `Key::Unicode` 承载（Windows 专属变体不参与跨平台解析）。
    assert_eq!(ComputerTool::parse_key("a").unwrap(), Key::Unicode('a'));
    assert_eq!(ComputerTool::parse_key("Z").unwrap(), Key::Unicode('z'));
    assert_eq!(ComputerTool::parse_key("7").unwrap(), Key::Unicode('7'));
    assert_eq!(ComputerTool::parse_key("f5").unwrap(), Key::F5);
    #[cfg(any(target_os = "windows", all(unix, not(target_os = "macos"))))]
    assert_eq!(ComputerTool::parse_key("F24").unwrap(), Key::F24);
    assert_eq!(ComputerTool::parse_key("kp_3").unwrap(), Key::Numpad3);
    assert_eq!(ComputerTool::parse_key("home").unwrap(), Key::Home);
    assert_eq!(ComputerTool::parse_key("pagedown").unwrap(), Key::PageDown);
    assert_eq!(ComputerTool::parse_key("delete").unwrap(), Key::Delete);
    assert_eq!(ComputerTool::parse_key("enter").unwrap(), Key::Return);
}

#[test]
fn parse_key_rejects_unknown_with_actionable_message() {
    // ADR-009 D6：错误信息给出可用键清单与组合写法，而非只回键名。
    let err = ComputerTool::parse_key("no_such_key").unwrap_err();
    assert!(err.contains("Unsupported key: 'no_such_key'"), "err: {err}");
    assert!(err.contains("a-z"), "err: {err}");
    assert!(err.contains("f1-f24"), "err: {err}");
    assert!(err.contains("modifiers=['ctrl']"), "err: {err}");
}

#[test]
fn parse_chord_splits_modifiers_from_main_key() {
    // ADR-009 D1：分离参数与 `ctrl+a` 字符串形式等价。
    let (modifiers, main) = ComputerTool::parse_chord("a", Some(&json!(["ctrl"]))).unwrap();
    assert_eq!(modifiers, vec![Key::Control]);
    assert_eq!(main, Key::Unicode('a'));

    let (modifiers, main) = ComputerTool::parse_chord("ctrl+a", None).unwrap();
    assert_eq!(modifiers, vec![Key::Control]);
    assert_eq!(main, Key::Unicode('a'));

    let (modifiers, main) = ComputerTool::parse_chord("ctrl+shift+s", None).unwrap();
    assert_eq!(modifiers, vec![Key::Control, Key::Shift]);
    assert_eq!(main, Key::Unicode('s'));

    // 无修饰键时主键原样解析。
    let (modifiers, main) = ComputerTool::parse_chord("escape", None).unwrap();
    assert!(modifiers.is_empty());
    assert_eq!(main, Key::Escape);
}

#[test]
fn parse_chord_deduplicates_modifiers() {
    // 重复修饰键只按一次，避免 Press 两次而 Release 一次导致卡键。
    let (modifiers, _) =
        ComputerTool::parse_chord("a", Some(&json!(["ctrl", "control", "CTRL"]))).unwrap();
    assert_eq!(modifiers, vec![Key::Control]);
}

#[test]
fn parse_chord_rejects_system_shortcuts() {
    // ADR-009 D5：系统级快捷键会逃出目标应用作用域，必须拒绝而非尽力发送。
    for chord in ["win+r", "alt+tab", "ctrl+escape", "ctrl+alt+delete"] {
        let err = ComputerTool::parse_chord(chord, None).unwrap_err();
        assert!(
            err.contains("acts on the system rather than the selected application"),
            "{chord}: {err}"
        );
    }
    // printscreen 单独按下也属系统级。
    let err = ComputerTool::parse_chord("printscreen", None).unwrap_err();
    assert!(err.contains("acts on the system"), "err: {err}");
}

#[test]
fn parse_chord_rejects_unknown_modifier() {
    let err = ComputerTool::parse_chord("a", Some(&json!(["hyper"]))).unwrap_err();
    assert!(err.contains("Unknown key modifier: hyper"), "err: {err}");
}
