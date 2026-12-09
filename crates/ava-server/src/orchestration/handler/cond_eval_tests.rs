//! `cond_eval` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use super::*;
use serde_json::json;

fn pool() -> HashMap<String, Value> {
    serde_json::from_value(json!({
        "start": { "text": "我要请假", "count": 2, "flag": true, "empty": "", "nil": null },
        "agent": { "structured": { "score": 3.5 } }
    }))
    .expect("pool literal is valid")
}

fn cond(left_ref: &str, op: CondOp, right: Value) -> RouterCond {
    RouterCond {
        left_ref: left_ref.to_string(),
        operator: op,
        right_value: right,
    }
}

fn group(logic: GroupLogic, conds: Vec<RouterCond>) -> RouterGroup {
    RouterGroup {
        logic,
        conditions: conds,
    }
}

#[test]
fn text_operators() {
    let p = pool();
    assert!(eval_cond(
        &cond("start.text", CondOp::Contains, json!("请假")),
        &p
    ));
    assert!(!eval_cond(
        &cond("start.text", CondOp::Contains, json!("报销")),
        &p
    ));
    assert!(eval_cond(
        &cond("start.text", CondOp::NotContains, json!("报销")),
        &p
    ));
    assert!(eval_cond(
        &cond("start.text", CondOp::StartsWith, json!("我要")),
        &p
    ));
    assert!(eval_cond(
        &cond("start.text", CondOp::EndsWith, json!("请假")),
        &p
    ));
}

#[test]
fn equality_is_loose_for_numbers_and_bools() {
    let p = pool();
    assert!(eval_cond(
        &cond("start.count", CondOp::Equals, json!(2)),
        &p
    ));
    assert!(eval_cond(
        &cond("start.count", CondOp::Equals, json!("2")),
        &p
    ));
    assert!(eval_cond(
        &cond("start.flag", CondOp::Equals, json!("true")),
        &p
    ));
    assert!(!eval_cond(
        &cond("start.count", CondOp::Equals, json!("3")),
        &p
    ));
    assert!(eval_cond(
        &cond("start.count", CondOp::NotEquals, json!("3")),
        &p
    ));
}

#[test]
fn numeric_operators_coerce_string_right() {
    let p = pool();
    assert!(eval_cond(&cond("start.count", CondOp::Gte, json!("2")), &p));
    assert!(eval_cond(&cond("start.count", CondOp::Lt, json!("10")), &p));
    assert!(!eval_cond(&cond("start.count", CondOp::Gt, json!("2")), &p));
    assert!(eval_cond(
        &cond("agent.structured.score", CondOp::Gte, json!("3")),
        &p
    ));
}

#[test]
fn empty_semantics() {
    let p = pool();
    assert!(eval_cond(
        &cond("start.empty", CondOp::IsEmpty, json!(null)),
        &p
    ));
    assert!(eval_cond(
        &cond("start.nil", CondOp::IsEmpty, json!(null)),
        &p
    ));
    assert!(eval_cond(
        &cond("start.missing", CondOp::IsEmpty, json!(null)),
        &p
    ));
    assert!(eval_cond(
        &cond("start.count", CondOp::IsNotEmpty, json!(null)),
        &p
    ));
}

#[test]
fn missing_left_is_false_for_text_and_numeric_ops() {
    let p = pool();
    for op in [
        CondOp::Contains,
        CondOp::NotContains,
        CondOp::Gt,
        CondOp::Lt,
    ] {
        assert!(
            !eval_cond(&cond("start.missing", op, json!("x")), &p),
            "{op:?} on missing left should be false"
        );
    }
    // 容器左值同样不参与文本/数值算子。
    assert!(!eval_cond(
        &cond("start", CondOp::Contains, json!("count")),
        &p
    ));
}

#[test]
fn group_logic_and_or() {
    let p = pool();
    let and = group(
        GroupLogic::And,
        vec![
            cond("start.text", CondOp::Contains, json!("请假")),
            cond("start.count", CondOp::Equals, json!(2)),
        ],
    );
    assert!(eval_group(&and, &p));
    let or = group(
        GroupLogic::Or,
        vec![
            cond("start.text", CondOp::Contains, json!("报销")),
            cond("start.count", CondOp::Equals, json!(2)),
        ],
    );
    assert!(eval_group(&or, &p));
    let and_fail = group(
        GroupLogic::And,
        vec![
            cond("start.text", CondOp::Contains, json!("报销")),
            cond("start.count", CondOp::Equals, json!(2)),
        ],
    );
    assert!(!eval_group(&and_fail, &p));
}

#[test]
fn empty_group_never_matches() {
    let p = pool();
    assert!(!eval_group(&group(GroupLogic::And, vec![]), &p));
    assert!(!eval_group(&group(GroupLogic::Or, vec![]), &p));
}

#[test]
fn op_roundtrips_serde() {
    for (op, tag) in [
        (CondOp::NotContains, "not_contains"),
        (CondOp::StartsWith, "starts_with"),
        (CondOp::IsNotEmpty, "is_not_empty"),
        (CondOp::Gte, "gte"),
    ] {
        assert_eq!(serde_json::to_string(&op).unwrap(), format!("\"{tag}\""));
    }
}
