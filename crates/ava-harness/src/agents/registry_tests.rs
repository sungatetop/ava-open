//! `registry` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn reserve_spawn_slot_enforces_concurrency_limit() {
    let registry = AgentRegistry::new().with_limits(Some(2), None);
    let r1 = registry.reserve_spawn_slot().unwrap();
    let r2 = registry.reserve_spawn_slot().unwrap();
    assert_eq!(registry.active_spawn_count(), 2);
    assert_eq!(
        registry.reserve_spawn_slot().unwrap_err(),
        AgentLimitError::ConcurrentLimit { max: 2 }
    );
    drop(r1);
    assert_eq!(registry.active_spawn_count(), 1);
    // 释放后可再次预留。
    let _r3 = registry.reserve_spawn_slot().unwrap();
    assert_eq!(registry.active_spawn_count(), 2);
    drop(r2);
    drop(_r3);
    assert_eq!(registry.active_spawn_count(), 0);
}

#[test]
fn unlimited_registry_never_blocks() {
    let registry = AgentRegistry::new();
    let r1 = registry.reserve_spawn_slot().unwrap();
    let r2 = registry.reserve_spawn_slot().unwrap();
    assert_eq!(registry.active_spawn_count(), 2);
    drop(r1);
    drop(r2);
}

#[test]
fn exceeds_spawn_depth_limit_respects_max() {
    let none = AgentRegistry::new();
    assert!(!none.exceeds_spawn_depth_limit(100));

    let limited = AgentRegistry::new().with_limits(None, Some(3));
    assert!(!limited.exceeds_spawn_depth_limit(3));
    assert!(limited.exceeds_spawn_depth_limit(4));
}

#[test]
fn children_and_descendants_trace_spawn_tree() {
    let registry = AgentRegistry::new();
    let (root, _) = registry.register_child("general-purpose", None);
    let (child1, _) = registry.register_child("general-purpose", Some(&root));
    let (child2, _) = registry.register_child("general-purpose", Some(&root));
    let (grandchild, _) = registry.register_child("general-purpose", Some(&child1));

    // 直接子节点：root 的两个孩子。
    let children = registry.children_of(&root);
    assert_eq!(children.len(), 2);
    assert!(children.iter().any(|a| a.agent_id == child1));
    assert!(children.iter().any(|a| a.agent_id == child2));
    // child1 无直接子节点之外的兄弟。
    assert!(registry.children_of(&child2).is_empty());

    // 全部后代（含间接）：child1、child2、grandchild。
    let descendants = registry.descendants_of(&root);
    let ids: std::collections::HashSet<String> =
        descendants.into_iter().map(|a| a.agent_id).collect();
    assert!(ids.contains(&child1));
    assert!(ids.contains(&child2));
    assert!(ids.contains(&grandchild));
    // child1 的后代仅 grandchild。
    let d1 = registry.descendants_of(&child1);
    assert_eq!(d1.len(), 1);
    assert_eq!(d1[0].agent_id, grandchild);
}