//! `group_workspace` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn roster_member(peer_id: &str, name: &str, role: &str) -> crate::group_store::MirrorMember {
    crate::group_store::MirrorMember {
        peer_id: peer_id.to_string(),
        name: name.to_string(),
        role: role.to_string(),
        status: "Joined".to_string(),
        is_self: false,
    }
}

/// 小群（≤ 阈值）全量列出成员，行按字典序稳定排序。
#[test]
fn agents_md_small_group_lists_full_roster() {
    let members = vec![
        roster_member("b-2", "李娜", "member"),
        roster_member("a-1", "张伟", "owner"),
    ];
    let body = agents_md_body("g-1", "测试群", "me-1", "测试实例", &members);
    assert!(body.contains("- 张伟（id=a-1，owner）"));
    assert!(body.contains("- 李娜（id=b-2，member）"));
    // 排序稳定：a-1 在 b-2 之前，避免顺序抖动触发文件覆盖。
    let zhang = body.find("- 张伟").unwrap();
    let li = body.find("- 李娜").unwrap();
    assert!(zhang < li);
}

/// 阈值边界（恰好等于阈值）仍走全量名册。
#[test]
fn agents_md_roster_threshold_is_inclusive() {
    let members: Vec<_> = (0..AGENTS_MD_ROSTER_LIMIT)
        .map(|i| roster_member(&format!("m-{i:03}"), &format!("成员{i:03}"), "member"))
        .collect();
    let body = agents_md_body("g-1", "群", "me-1", "测试实例", &members);
    assert!(body.contains("m-000"));
    assert!(!body.contains("本群共"));
}

/// 大群（> 阈值）降级为摘要：只保留总数、群主与查询指引，普通成员不落盘。
#[test]
fn agents_md_large_group_degrades_to_summary() {
    let mut members = vec![roster_member("owner-1", "群主", "owner")];
    for i in 0..AGENTS_MD_ROSTER_LIMIT {
        members.push(roster_member(
            &format!("m-{i:03}"),
            &format!("成员{i:03}"),
            "member",
        ));
    }
    let body = agents_md_body("g-1", "大群", "me-1", "测试实例", &members);
    assert!(body.contains(&format!("本群共 {} 名成员", members.len())));
    assert!(body.contains("- 群主：群主（id=owner-1）"));
    assert!(body.contains("ListGroupMembers"));
    // 普通成员 id 不进常驻提示词。
    assert!(!body.contains("m-000"));
}
