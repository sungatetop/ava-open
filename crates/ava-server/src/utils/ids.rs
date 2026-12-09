//! 冒号限定标识符解析（`provider:model`、`pluginId:skillName`）。

/// 从 `provider:model` 标识中剥掉 provider 前缀，返回裸模型名（供请求体 / QueryConfig 使用）。
pub(crate) fn bare_model(model: &str) -> &str {
    model.split_once(':').map(|(_, m)| m).unwrap_or(model)
}

/// 解析插件 mention token：`pluginId` 或 `pluginId:skillName`
/// （纯函数，便于单测）。返回 `(plugin_id, 可选 skill_name)`。
pub(crate) fn parse_plugin_token(raw: &str) -> (&str, Option<&str>) {
    match raw.split_once(':') {
        Some((pid, rest)) if !rest.is_empty() => (pid, Some(rest)),
        _ => (raw, None),
    }
}
