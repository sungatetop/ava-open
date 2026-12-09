//! golden 差分测试：遍历 `fixtures/ui_workflows/*.json`，以
//! `fixtures/object_info_min.json` 作为 object_info 执行 [`ui_to_api`]，
//! 与 Python 参考实现产出的 `fixtures/golden_api/` 同名基准文件比较。
//!
//! 比较语义：
//! - 键序无关（serde_json Map 的相等比较本身不看插入顺序）；
//! - 纯数值表示差异（`1` vs `1.0`）在比较前归一化，见 [`normalize_numbers`]；
//!   任何语义差异（缺节点、缺输入、值不同）都会导致失败，不做放宽。

use std::fs;
use std::path::Path;

use ava_comfy::ui_to_api;
use serde_json::Value;

/// 纯数值表示归一化：JSON 中 `1` 与 `1.0` 数值相等但表示不同（serde_json
/// 区分 i64/u64/f64，Python 侧 json round-trip 与 dict 运算可能改变
/// int/float 形态，如 `widgets_values` 槽位默认值）。语义以数值为准，比较
/// 前把全部 Number 归一为 f64；fixture 数值均在 2^53 精度范围内，转换无损。
fn normalize_numbers(value: &Value) -> Value {
    match value {
        Value::Number(n) => match n.as_f64().and_then(serde_json::Number::from_f64) {
            Some(f) => Value::Number(f),
            None => Value::Number(n.clone()),
        },
        Value::Array(items) => Value::Array(items.iter().map(normalize_numbers).collect()),
        Value::Object(entries) => Value::Object(
            entries
                .iter()
                .map(|(k, v)| (k.clone(), normalize_numbers(v)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// 列出目录下全部 `.json` 文件名（排序保证确定性）。
fn list_json_files(dir: &Path) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut names: Vec<String> = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|bad| format!("non-UTF8 fixture name: {bad:?}"))?;
        if name.ends_with(".json") {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// 截断长值文本，便于失败报告阅读。
fn truncate(text: &str) -> String {
    if text.chars().count() <= 96 {
        return text.to_string();
    }
    let prefix: String = text.chars().take(96).collect();
    format!("{prefix}…")
}

/// 追加单个节点的差异明细（inputs 键集与取值、class_type、_meta）。
fn describe_node_diff(key: &str, actual: &Value, golden: &Value, lines: &mut Vec<String>) {
    if actual.get("class_type") != golden.get("class_type") {
        lines.push(format!(
            "  节点 {key} class_type 不一致: actual={} golden={}",
            truncate(
                &actual
                    .get("class_type")
                    .map(Value::to_string)
                    .unwrap_or_default()
            ),
            truncate(
                &golden
                    .get("class_type")
                    .map(Value::to_string)
                    .unwrap_or_default()
            ),
        ));
    }
    if actual.get("_meta") != golden.get("_meta") {
        lines.push(format!(
            "  节点 {key} _meta 不一致: actual={} golden={}",
            truncate(
                &actual
                    .get("_meta")
                    .map(Value::to_string)
                    .unwrap_or_default()
            ),
            truncate(
                &golden
                    .get("_meta")
                    .map(Value::to_string)
                    .unwrap_or_default()
            ),
        ));
    }
    let (Some(actual_inputs), Some(golden_inputs)) = (
        actual.get("inputs").and_then(Value::as_object),
        golden.get("inputs").and_then(Value::as_object),
    ) else {
        lines.push(format!(
            "  节点 {key} inputs 结构不一致: actual={} golden={}",
            truncate(
                &actual
                    .get("inputs")
                    .map(Value::to_string)
                    .unwrap_or_default()
            ),
            truncate(
                &golden
                    .get("inputs")
                    .map(Value::to_string)
                    .unwrap_or_default()
            ),
        ));
        return;
    };
    for (name, golden_value) in golden_inputs {
        match actual_inputs.get(name) {
            None => lines.push(format!(
                "  节点 {key} 缺少输入 {name}（golden={})",
                truncate(&golden_value.to_string()),
            )),
            Some(actual_value) if actual_value != golden_value => lines.push(format!(
                "  节点 {key} 输入 {name} 不一致: actual={} golden={}",
                truncate(&actual_value.to_string()),
                truncate(&golden_value.to_string()),
            )),
            Some(_) => {}
        }
    }
    for (name, actual_value) in actual_inputs {
        if !golden_inputs.contains_key(name.as_str()) {
            lines.push(format!(
                "  节点 {key} 多余输入 {name}（actual={})",
                truncate(&actual_value.to_string()),
            ));
        }
    }
}

/// 汇总一个用例的顶层差异；完全一致时返回 `None`。
fn describe_diff(actual: &Value, golden: &Value) -> Option<String> {
    let (Some(actual_map), Some(golden_map)) = (actual.as_object(), golden.as_object()) else {
        return Some("顶层结构不是 JSON 对象".to_string());
    };
    let mut lines: Vec<String> = Vec::new();
    for (key, golden_node) in golden_map {
        match actual_map.get(key) {
            None => lines.push(format!("  缺失节点 {key}")),
            Some(actual_node) => describe_node_diff(key, actual_node, golden_node, &mut lines),
        }
    }
    for key in actual_map.keys() {
        if !golden_map.contains_key(key.as_str()) {
            lines.push(format!("  多余节点 {key}"));
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

#[test]
fn golden_workflows_match_reference_output() -> Result<(), Box<dyn std::error::Error>> {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let object_info: Value =
        serde_json::from_str(&fs::read_to_string(fixtures.join("object_info_min.json"))?)?;
    let cases = list_json_files(&fixtures.join("ui_workflows"))?;
    assert!(!cases.is_empty(), "ui_workflows fixtures 目录为空");

    let mut failures: Vec<String> = Vec::new();
    for case in &cases {
        let ui: Value = serde_json::from_str(&fs::read_to_string(
            fixtures.join("ui_workflows").join(case),
        )?)?;
        let golden: Value =
            serde_json::from_str(&fs::read_to_string(fixtures.join("golden_api").join(case))?)?;
        match ui_to_api(&ui, &object_info) {
            Ok(actual) => {
                let (normalized_actual, normalized_golden) =
                    (normalize_numbers(&actual), normalize_numbers(&golden));
                if normalized_actual != normalized_golden {
                    let mut report = format!("{case}: 与 golden 输出不一致");
                    if let Some(detail) = describe_diff(&normalized_actual, &normalized_golden) {
                        report.push('\n');
                        report.push_str(&detail);
                    }
                    failures.push(report);
                }
            }
            Err(err) => failures.push(format!("{case}: 转换失败: {err}")),
        }
    }
    assert!(
        failures.is_empty(),
        "\n{} 个工作流与 golden 不一致:\n{}",
        failures.len(),
        failures.join("\n---\n")
    );
    Ok(())
}
