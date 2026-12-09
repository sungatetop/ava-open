//! `gate` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use ava_harness::message::AssistantMessage;
use ava_providers::ToolCall;
use std::sync::atomic::{AtomicBool, Ordering};

fn input(name: &str) -> BeforeToolCallInput {
    BeforeToolCallInput {
        assistant_message: Arc::new(AssistantMessage::empty("model-a")),
        tool_call: ToolCall {
            id: "c1".into(),
            name: name.into(),
            arguments: serde_json::json!({}),
        },
    }
}

fn probe(active: bool) -> PlanGateProbe {
    let flag = Arc::new(AtomicBool::new(active));
    Arc::new(move || flag.load(Ordering::SeqCst))
}

fn block_all(reason: &'static str) -> BeforeToolCall {
    Arc::new(move |_| {
        Box::pin(async move {
            Some(BeforeToolCallResult {
                block: true,
                reason: Some(reason.into()),
                terminate: false,
            })
        })
    })
}

#[tokio::test]
async fn plan_gate_blocks_write_and_passes_read_when_active() {
    let gate = plan_gate_hook(probe(true));
    let write = gate(input("WriteFile")).await.expect("blocked");
    assert!(write.block);
    assert_eq!(
        write.reason.as_deref(),
        Some("plan 模式下子代理仅限只读工具")
    );
    // 只读白名单放行；shell 双名已收录白名单（只读操作，写副作用靠提示词约束）；
    // 未知工具不在白名单，阻断。
    assert!(gate(input("ReadFile")).await.is_none());
    assert!(gate(input("Grep")).await.is_none());
    assert!(gate(input("PowerShell")).await.is_none());
    assert!(gate(input("Bash")).await.is_none());
    assert!(gate(input("UnknownTool")).await.is_some());
}

#[tokio::test]
async fn plan_gate_passes_everything_when_inactive() {
    let gate = plan_gate_hook(probe(false));
    assert!(gate(input("WriteFile")).await.is_none());
    assert!(gate(input("PowerShell")).await.is_none());
}

#[tokio::test]
async fn chain_short_circuits_on_first_block() {
    let gate = plan_gate_hook(probe(true));
    let second = block_all("second");
    let chained = chain(gate, second);
    // first 阻断：second 未被触达（reason 来自 first）。
    let result = chained(input("WriteFile")).await.expect("blocked");
    assert_eq!(
        result.reason.as_deref(),
        Some("plan 模式下子代理仅限只读工具")
    );
}

#[tokio::test]
async fn chain_falls_through_to_second() {
    let gate = plan_gate_hook(probe(false));
    let second = block_all("second");
    let chained = chain(gate, second);
    // first 放行：second 裁决。
    let result = chained(input("WriteFile")).await.expect("blocked");
    assert_eq!(result.reason.as_deref(), Some("second"));
}
