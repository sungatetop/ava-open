//! `prompt` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn picks_first_option_deterministically() {
    assert_eq!(process_dynamic_prompt("{a|b|c}"), "a");
    assert_eq!(process_dynamic_prompt("x {a|b} y"), "x a y");
    assert_eq!(process_dynamic_prompt("{only}"), "only");
}

#[test]
fn nested_groups_recurse_into_first_choice() {
    // Python: 外层随机选 "a{b|c}" 后递归解析内层；确定性实现取 a、b。
    assert_eq!(process_dynamic_prompt("{a{b|c}|d}"), "ab");
    assert_eq!(process_dynamic_prompt("{x|{p|q}}"), "x");
    assert_eq!(process_dynamic_prompt("{{p|q}|z}"), "p");
}

#[test]
fn escapes_survive_group_parsing() {
    assert_eq!(process_dynamic_prompt("\\{a|b\\}"), "{a|b}");
    assert_eq!(process_dynamic_prompt("{a\\|b|c}"), "a|b");
    assert_eq!(process_dynamic_prompt("{a\\{b}"), "a{b");
}

#[test]
fn comments_are_stripped_like_python_regex() {
    assert_eq!(process_dynamic_prompt("x /* c */ y"), "x  y");
    assert_eq!(process_dynamic_prompt("x // rest\ny"), "x \ny");
    // 未闭合块注释：正则无匹配，原文保留。
    assert_eq!(process_dynamic_prompt("a /* b"), "a /* b");
    // 空注释体亦可剥离。
    assert_eq!(process_dynamic_prompt("a/**/b"), "ab");
    assert_eq!(process_dynamic_prompt("a//\nb"), "a\nb");
}

#[test]
fn unterminated_group_degrades_silently() {
    // 前端对畸形输入静默降级：unterminated 组取已解析的首个选项。
    assert_eq!(process_dynamic_prompt("{a|b"), "a");
    assert_eq!(process_dynamic_prompt("{a"), "a");
    // 嵌套的闭 `}` 正确计入深度。
    assert_eq!(process_dynamic_prompt("{a{b|c}"), "ab");
}

#[test]
fn deep_nesting_hits_defensive_cap() {
    let deep = format!("{}x{}", "{".repeat(500), "}".repeat(500));
    let out = process_dynamic_prompt(&deep);
    // 超限后原样返回剩余文本，不崩溃。
    assert!(out.contains('x'));
}
