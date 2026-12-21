//! `model` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::generate_member_ids;

#[test]
fn generate_member_ids_sanitizes_and_dedups_in_order() {
    let ids = generate_member_ids(["小明", "小明", "小明", "A/B C", "a_b-c"]).unwrap();
    assert_eq!(
        ids,
        vec![
            "member-小明",
            "member-小明-2",
            "member-小明-3",
            "member-A-B-C",
            "member-a_b-c",
        ],
        "同名成员按顺序追加 -2/-3，特殊字符折叠为 -，保留 _ 与 -"
    );
}

#[test]
fn generate_member_ids_collision_with_suffixed_base_skips_occupied() {
    // 清洗后名称本身以 "-2" 结尾并与后缀碰撞：取首个未占用值。
    let ids = generate_member_ids(["小明", "小明-2", "小明-2"]).unwrap();
    assert_eq!(
        ids,
        vec!["member-小明", "member-小明-2", "member-小明-2-2"],
        "第二次「小明-2」基础 id 已被占用 → member-小明-2-2"
    );
    // 先占用带后缀名后，后续同名成员跳过已占用后缀。
    let ids = generate_member_ids(["小明", "小明-2", "小明"]).unwrap();
    assert_eq!(
        ids,
        vec!["member-小明", "member-小明-2", "member-小明-3"],
        "member-小明-2 已被占用 → 顺延到 member-小明-3"
    );
}

#[test]
fn generate_member_ids_rejects_empty_and_symbol_only_names() {
    for bad in ["", "   ", "///", "！！"] {
        let err = generate_member_ids([bad]).unwrap_err();
        assert!(err.contains("成员名称"), "错误应可读: {err}");
    }
    // 空名夹杂在队列中同样整体拒绝（不做自动编号）。
    assert!(generate_member_ids(["有效名", "  "]).is_err());
}

#[test]
fn generate_member_ids_trims_and_strips_edge_dashes() {
    let ids = generate_member_ids(["  -小明-  "]).unwrap();
    assert_eq!(ids, vec!["member-小明"], "首尾空白与 - 去除");
    assert_eq!(
        generate_member_ids(Vec::<&str>::new()).unwrap(),
        Vec::<String>::new()
    );
}
