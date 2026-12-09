//! Python 语义辅助函数：数值字符串化、真值判断、宽容比较。
//!
//! 复现参考实现对 JSON 值的隐式 Python 语义（`str()`、truthiness、`==`），
//! 避免 Rust 强类型与 Python 动态类型的行为偏差。

use serde_json::Value;

/// Python `str()` 语义的标量键（用于 dict 查找/变量名等场景）。
///
/// 对应 Python 侧大量出现的 `str(value)`：`str(1)` → `"1"`、`str(1.0)` →
/// `"1.0"`、`str(None)` → `"None"`、`str(True)` → `"True"`；非标量按 JSON
/// 序列化兜底（Python 侧实际极少出现该形态）。
pub(super) fn scalar_key(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => python_number_str(n),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

/// Python `repr`/`str` 对 JSON 数字的字符串化：整数不带小数点，
/// 浮点整值带 `.0`（`1.0` → `"1.0"`），其余按 Rust 默认浮点格式。
pub(super) fn python_number_str(n: &serde_json::Number) -> String {
    if let Some(i) = n.as_i64() {
        return i.to_string();
    }
    if let Some(u) = n.as_u64() {
        return u.to_string();
    }
    match n.as_f64() {
        Some(f) if f.is_finite() && f == f.trunc() && f.abs() < 1e16 => format!("{f:.1}"),
        Some(f) => format!("{f}"),
        None => n.to_string(),
    }
}

/// Python truthiness：`None`/`False`/`0`/空串/空容器为假，其余为真。
pub(super) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// 宽容相等：两侧均为数字时按 f64 数值比较（`1` 与 `1.0` 视为相等，
/// 对应 Python `1 == 1.0`），其余按严格 JSON 相等。
pub(super) fn values_eq_loose(a: &Value, b: &Value) -> bool {
    if let (Some(x), Some(y)) = (a.as_f64(), b.as_f64()) {
        return x == y;
    }
    a == b
}

/// 仅整型数字取 i64（排除 bool 与浮点），对应 Python 侧
/// `isinstance(link_id, int)` 的严格形态检查。
pub(super) fn as_int(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) if !n.is_f64() => n.as_i64(),
        _ => None,
    }
}

/// Python dict int 键宽松匹配：浮点整值也命中整数键（`1.0` 命中键 `1`，
/// 因 `hash(1.0) == hash(1)` 且 `1 == 1.0`）。
pub(super) fn int_key_loose(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) if !n.is_f64() => n.as_i64(),
        Value::Number(n) => n.as_f64().and_then(|f| {
            if f.is_finite() && f == f.trunc() {
                i64::try_from(f as i128).ok()
            } else {
                None
            }
        }),
        _ => None,
    }
}

/// Python `int()` 的宽容转换（int/float 截断/数字字符串），失败返回 None。
/// 对应 `int(src_slot)` 的 try/except 形态。
pub(super) fn py_int_cast(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_f64().map(|f| f.trunc() as i64),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// litegraph mode 比较：`node.get("mode", 0) in (2, 4)` —— 宽容接受
/// 浮点形态的 mode 值。
pub(super) fn mode_is(value: Option<&Value>, mode: i64) -> bool {
    value
        .and_then(Value::as_f64)
        .is_some_and(|m| m == mode as f64)
}

/// `str(value)`，`None` → `"None"`（Python 缺键与 None 同形）。
pub(super) fn py_str(value: Option<&Value>) -> String {
    value.map(scalar_key).unwrap_or_else(|| "None".into())
}

/// 节点 id 的字符串键：`str(node.get("id"))`。
pub(super) fn id_key(node: &Value) -> String {
    py_str(node.get("id"))
}

#[cfg(test)]
#[path = "json_tests.rs"]
mod tests;
