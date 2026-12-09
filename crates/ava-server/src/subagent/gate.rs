//! 子代理 `before_tool_call` 门禁与组合器（M7 plan 门禁线收口，设计 §4.4）。
//!
//! - [`plan_gate_hook`]：父会话 plan 模式激活时，子代理仅限只读工具白名单
//!   （`read_only_tools()`），其余阻断——对齐 claude-code `planModeRequired`
//!   优先于 bypass 的安全兜底，杜绝借子代理绕过 plan 审批；
//! - [`chain`]：先门禁后审批的钩子串联，任一 `block` 即短路。

use std::sync::Arc;

use ava_harness::hooks::{BeforeToolCall, BeforeToolCallInput, BeforeToolCallResult};
use futures_util::future::BoxFuture;

/// plan 模式探针：返回父会话 plan 模式是否激活（由装配方注入 `SessionModeState` 读数）。
pub type PlanGateProbe = Arc<dyn Fn() -> bool + Send + Sync>;

/// 构造 plan 门禁钩子：激活时非只读工具直接阻断（不产生审批请求，fail-closed）。
pub fn plan_gate_hook(is_plan: PlanGateProbe) -> BeforeToolCall {
    Arc::new(move |input: BeforeToolCallInput| {
        let is_plan = Arc::clone(&is_plan);
        Box::pin(async move {
            if !is_plan() {
                return None;
            }
            if ava_harness::agents::read_only_tools().contains(&input.tool_call.name) {
                return None;
            }
            Some(BeforeToolCallResult {
                block: true,
                reason: Some("plan 模式下子代理仅限只读工具".into()),
                terminate: false,
            })
        }) as BoxFuture<'static, Option<BeforeToolCallResult>>
    })
}

/// 钩子组合器：先 `first` 后 `second`，`first` 返回 `block` 即短路。
///
/// `Some(block=false)` 视为放行继续（保留 reason 语义交由后续钩子裁决）。
pub fn chain(first: BeforeToolCall, second: BeforeToolCall) -> BeforeToolCall {
    Arc::new(move |input: BeforeToolCallInput| {
        let first = Arc::clone(&first);
        let second = Arc::clone(&second);
        Box::pin(async move {
            if let Some(result) = first(input.clone()).await {
                if result.block {
                    return Some(result);
                }
            }
            second(input).await
        }) as BoxFuture<'static, Option<BeforeToolCallResult>>
    })
}

#[cfg(test)]
#[path = "gate_tests.rs"]
mod tests;
