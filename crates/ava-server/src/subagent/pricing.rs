//! 子代理花费计算（P1-2）：按有效模型查单价，把 token 用量折算为美元成本。
//!
//! 单价来源：models 表内存索引的 [`ava_providers::ModelEntry`]（`/models` 同步的
//! `prices`，供应商原样保留）。解释规则保守——仅识别「每千 Token」的输入/输出
//! 单价（见 [`ava_providers::per_1k_token_prices`]）；未配置或无法解释时成本
//! 保持 0.0（不猜测，避免失真数据污染用量统计）。

use ava_providers::per_1k_token_prices;

use crate::providers::router::ProviderRouter;

/// 按模型标识（`provider:model` 或裸模型名）查找单价并计算花费（美元）。
pub(crate) fn cost_usd_for(
    router: &ProviderRouter,
    model: &str,
    input_tokens: u64,
    output_tokens: u64,
) -> f64 {
    router
        .model_entry_any(model)
        .map(|m| cost_of(&m.prices, input_tokens, output_tokens))
        .unwrap_or(0.0)
}

/// 按每千 Token 输入/输出单价折算花费；单价不可解释时 0.0。
fn cost_of(prices: &[ava_providers::ModelPrice], input_tokens: u64, output_tokens: u64) -> f64 {
    match per_1k_token_prices(prices) {
        Some((input_price, output_price)) => {
            input_tokens as f64 / 1000.0 * input_price
                + output_tokens as f64 / 1000.0 * output_price
        }
        None => 0.0,
    }
}

#[cfg(test)]
#[path = "pricing_tests.rs"]
mod tests;
