//! Router 条件组求值器（对齐 Dify if-else 条件组语义，纯 Rust 零 LLM）。
//!
//! 左值经变量池点号路径解析（复用 [`resolve_graph_value`]），未解析到视作
//! Null。算子语义约定：
//! - 文本类（contains/starts_with/ends_with）与数值类（gt/lt/gte/lte）在左值
//!   缺失（Null/容器）或右值不可比对时一律 false，不产生隐式真值；
//! - equals/not_equals 按值全等比较（数值宽松：`"1" == 1`、`"true" == true`）；
//! - is_empty/is_not_empty 有完整 Null 语义。

use std::collections::HashMap;

use serde_json::Value;

use crate::orchestration::model::{CondOp, GroupLogic, RouterCond, RouterGroup};
use crate::orchestration::template::resolve_graph_value;

/// 求值单条条件。
pub(crate) fn eval_cond(cond: &RouterCond, pool: &HashMap<String, Value>) -> bool {
    let left = resolve_graph_value(pool, &cond.left_ref).unwrap_or(Value::Null);
    eval_op(cond.operator, &left, &cond.right_value)
}

/// 求值条件组：组内条件按 logic 汇聚；空组恒 false（避免无条件分支被静默命中）。
pub(crate) fn eval_group(group: &RouterGroup, pool: &HashMap<String, Value>) -> bool {
    if group.conditions.is_empty() {
        return false;
    }
    match group.logic {
        GroupLogic::And => group.conditions.iter().all(|c| eval_cond(c, pool)),
        GroupLogic::Or => group.conditions.iter().any(|c| eval_cond(c, pool)),
    }
}

/// 单算子求值（纯函数，`cond` 与 `group` 均委托到此）。
fn eval_op(op: CondOp, left: &Value, right: &Value) -> bool {
    match op {
        CondOp::IsEmpty => is_empty_value(left),
        CondOp::IsNotEmpty => !is_empty_value(left),
        CondOp::Contains => as_text_pair(left, right).is_some_and(|(l, r)| l.contains(&r)),
        CondOp::NotContains => as_text_pair(left, right).is_some_and(|(l, r)| !l.contains(&r)),
        CondOp::StartsWith => as_text_pair(left, right).is_some_and(|(l, r)| l.starts_with(&r)),
        CondOp::EndsWith => as_text_pair(left, right).is_some_and(|(l, r)| l.ends_with(&r)),
        CondOp::Equals => values_equal(left, right),
        CondOp::NotEquals => !values_equal(left, right),
        CondOp::Gt => num_pair(left, right).is_some_and(|(x, y)| x > y),
        CondOp::Lt => num_pair(left, right).is_some_and(|(x, y)| x < y),
        CondOp::Gte => num_pair(left, right).is_some_and(|(x, y)| x >= y),
        CondOp::Lte => num_pair(left, right).is_some_and(|(x, y)| x <= y),
    }
}

/// 值 → 文本：字符串直取，数值/布尔序列化；Null/容器不参与文本算子（返回 None）。
fn as_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(_) | Value::Bool(_) => Some(v.to_string()),
        _ => None,
    }
}

/// 文本算子两侧（任一侧不可文本化即 None）。
fn as_text_pair(left: &Value, right: &Value) -> Option<(String, String)> {
    Some((as_text(left)?, as_text(right)?))
}

/// 数值：Number 直取，字符串宽容解析（FE 文本输入的右值）。
fn as_num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn num_pair(left: &Value, right: &Value) -> Option<(f64, f64)> {
    Some((as_num(left)?, as_num(right)?))
}

/// 空判定：Null/空串/空数组/空对象为空。
fn is_empty_value(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        Value::Bool(_) | Value::Number(_) => false,
    }
}

/// 值相等：数值归一比较；字符串侧与数值/布尔宽容比较；其余严格全等。
fn values_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::String(s), other) | (other, Value::String(s)) => match other {
            Value::String(t) => s == t,
            Value::Number(n) => n
                .as_f64()
                .is_some_and(|y| s.trim().parse::<f64>().ok().is_some_and(|x| x == y)),
            Value::Bool(x) => s.trim().eq_ignore_ascii_case(&x.to_string()),
            _ => false,
        },
        _ => a == b,
    }
}

#[cfg(test)]
#[path = "cond_eval_tests.rs"]
mod tests;
