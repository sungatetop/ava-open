//! `desktop_activity` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::{counts_as_user_input, idle_ms, AGENT_INPUT_TAG};

/// 真实设备产生的输入一律计入，即便 extra 恰好等于 agent 标记。
///
/// 这覆盖 `hDevice != 0` 的短路分支：物理鼠标/键盘的 `dwExtraInfo` 理论上不会
/// 是标记值，但判定必须优先看设备来源，不能被伪造的 extra 绕过。
#[test]
fn real_device_events_always_count_as_user_input() {
    assert!(counts_as_user_input(true, 0));
    assert!(counts_as_user_input(true, AGENT_INPUT_TAG as u32));
    assert!(counts_as_user_input(true, 0x0000_1234));
}

/// 无设备来源且 extra 等于 agent 标记 → ava 自身注入，必须排除（ADR-014 D3）。
#[test]
fn tagged_synthetic_events_are_excluded() {
    assert!(!counts_as_user_input(false, AGENT_INPUT_TAG as u32));
}

/// 无设备来源但 extra 不是标记 → 其他来源的注入（如第三方自动化），仍算用户输入。
#[test]
fn untagged_synthetic_events_count_as_user_input() {
    assert!(counts_as_user_input(false, 0));
    // enigo 默认 EVENT_MARKER(100) 注入的输入不属 ava agent，不能静默吞掉。
    assert!(counts_as_user_input(false, 100));
}

/// 标记值与 dsh `AgentInputTag` 保持同值，便于跨实现比对抓包。
#[test]
fn agent_input_tag_matches_dsh() {
    assert_eq!(AGENT_INPUT_TAG, 0x4453_4843);
}

/// 监视器能启动并给出随时间增长的（未被自身注入清零的）空闲值。
///
/// 需真实交互桌面：无桌面会话下 Raw Input 注册会失败并返回 `None`，故标记忽略。
#[test]
#[ignore = "requires a real Windows interactive desktop session"]
fn monitor_reports_increasing_idle_time() -> Result<(), String> {
    let first = idle_ms().ok_or("monitor unavailable")?;
    std::thread::sleep(std::time::Duration::from_millis(120));
    let second = idle_ms().ok_or("monitor unavailable")?;
    assert!(
        second >= first,
        "空闲值应单调不减: first={first} second={second}"
    );
    Ok(())
}

/// 核心回归（ADR-014）：经 `enigo_settings()` 注入的输入**不得**清零空闲值。
///
/// 这是本模块存在的唯一理由——旧实现用 `GetLastInputInfo` 时，注入会推进
/// `dwTime`，使空闲值归零，下一次动作必然白等满 `quiet_ms`。
///
/// 用键盘注入而非鼠标：远程桌面会话下鼠标移动还会经终端输入总线（`TERMINPUT_BUS`
/// 虚拟鼠标）额外产生一条 `hDevice != 0` 事件，与真实用户移动不可区分，见 ADR-014「后果」。
#[test]
#[ignore = "requires a real Windows interactive desktop session"]
fn agent_injection_does_not_reset_idle() -> Result<(), String> {
    use enigo::{Direction, Enigo, Key, Keyboard};

    let before = idle_ms().ok_or("monitor unavailable")?;
    let mut enigo = Enigo::new(&super::enigo_settings()).map_err(|e| e.to_string())?;
    // F20 是无副作用的可用功能键（跨平台存在），不影响任何应用状态。
    enigo
        .key(Key::F20, Direction::Click)
        .map_err(|e| e.to_string())?;
    std::thread::sleep(std::time::Duration::from_millis(150));
    let after = idle_ms().ok_or("monitor unavailable")?;
    // 注入被排除 → 空闲值继续累积（只会更大）；若被计入则会跌回 ~0。
    assert!(
        after >= before,
        "自身注入不应重置空闲值: before={before} after={after}"
    );
    Ok(())
}
