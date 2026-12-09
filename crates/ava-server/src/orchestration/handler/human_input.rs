//! 人工输入（HITL）节点：渲染表单并暂停等待用户提交（对齐 Dify human_input）。
//!
//! handler 只产出「暂停 sentinel」输出（[`AWAITING_INPUT_KEY`]），真正的暂停
//! 状态机（节点置 `AwaitingInput`、journal/WS 事件、执行循环提前退出）由
//! executor 识别 sentinel 后驱动；恢复由提交端点回填节点输出 + 增量续跑。

use std::future::Future;
use std::pin::Pin;

use serde_json::{json, Value};

use super::super::model::HumanInputConfig;
use super::{NodeContext, NodeHandler};

/// 暂停 sentinel 输出键：handler 返回 `{ "__awaiting_input__": {prompt, fields} }`，
/// executor 据此把节点置 `AwaitingInput` 并退出执行循环。
pub(crate) const AWAITING_INPUT_KEY: &str = "__awaiting_input__";

/// 人工输入节点 handler：渲染 prompt 模板（`{{#node.var#}}` 引用上游输出），
/// 携带表单字段定义暂停。不产生真实输出——输出由用户提交端点回填。
pub(crate) struct HumanInputHandler;

impl NodeHandler for HumanInputHandler {
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        _input: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move {
            let config = ctx.config().await?;
            let parsed: HumanInputConfig = match config {
                Some(v) => serde_json::from_value(v).unwrap_or_default(),
                None => HumanInputConfig::default(),
            };
            let pool = ctx.pool().await;
            let prompt = parsed
                .prompt
                .map(|p| {
                    if super::super::template::has_graph_refs(&p) {
                        super::super::template::render_graph_template(&p, &pool)
                    } else {
                        p
                    }
                })
                .unwrap_or_else(|| "请填写以下信息后继续".to_string());
            Ok(json!({
                AWAITING_INPUT_KEY: { "prompt": prompt, "fields": parsed.fields },
            }))
        })
    }
}

#[cfg(test)]
#[path = "human_input_tests.rs"]
mod tests;
