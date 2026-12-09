//! spill 组合器：retention 有界化 + spill 引用化 + 失败降级的一站式封装。
//!
//! 对齐 dsh `@deepseek-ai/dsh-spill-policy`：大输出工具在结果规范化边界调用
//! [`retain_with_spill`]——预算内原样返回；超限时经 [`TextRetainer`] 留存
//! 有界预览，完整原文落盘 spill 文件，并把「省略子句 + 定位 + 恢复指引」
//! 拼进返回文本；spill 落盘失败按设计 §3.5 降级为原样回填（宁多占 token
//! 不丢结果）。
//!
//! 机制库（[`crate::retention`] / [`crate::spill`]）与本组合器保持分离：
//! 组合器只把两条机制按固定策略接起来，不携带任何工具业务语义。

use crate::retention::{Omitted, TextRetainer, TextStrategy};
use crate::spill::{SaveTextSpill, SpillService, format_spill_notice};

/// 一次有界化的结果，可直接回填进工具结果 JSON。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundedText {
    pub text: String,
    /// 预算事实：模型可见文本相对完整结果是否被省略（spill 失败回填原文
    /// 时为 `false`——模型拿到了全部内容）。
    pub truncated: bool,
    /// 省略字节数（spill 成功时与 `text` 中的省略子句一致）。
    pub omitted_bytes: usize,
}

/// 策略的总字节预算（head + tail 之和；单窗口策略即其窗口大小）。
pub fn budget_of(strategy: TextStrategy) -> usize {
    match strategy {
        TextStrategy::Head { max_bytes } | TextStrategy::Tail { max_bytes } => max_bytes,
        TextStrategy::HeadTail { head_bytes, tail_bytes } => head_bytes + tail_bytes,
    }
}

/// 有界化 + spill 引用化。`spill` 为 `Some` 时，超限的完整原文落盘并在
/// 预览后拼接落盘通知；落盘失败降级为原样回填（`save` 内部已 warn）。
/// 未配置 spill（`None`）时保持纯有界化——有界返回，无恢复路径。
pub fn retain_with_spill(
    text: &str,
    strategy: TextStrategy,
    spill: Option<(&SpillService, &SaveTextSpill)>,
) -> BoundedText {
    if text.len() <= budget_of(strategy) {
        return BoundedText { text: text.to_string(), truncated: false, omitted_bytes: 0 };
    }
    let mut retainer = TextRetainer::new(strategy);
    retainer.push_str(text);
    let retained = retainer.finish();
    let omitted = match retained.omitted_bytes {
        Omitted::Exact(bytes) => bytes,
        Omitted::None | Omitted::Unknown => 0,
    };
    if let Some((service, req)) = spill {
        if let Some(reference) = service.save(req) {
            let notice = format_spill_notice(Omitted::Exact(omitted), 0, &reference);
            return BoundedText {
                text: format!("{}\n{notice}", retained.text),
                truncated: true,
                omitted_bytes: omitted,
            };
        }
        // 落盘失败：原样回填（宁多占 token 不丢结果）。
        return BoundedText { text: text.to_string(), truncated: false, omitted_bytes: 0 };
    }
    BoundedText { text: retained.text, truncated: true, omitted_bytes: omitted }
}

#[cfg(test)]
#[path = "spill_policy_tests.rs"]
mod tests;
