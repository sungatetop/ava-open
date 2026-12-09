//! `memory_brief` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use serial_test::serial;
use std::fs;
use std::path::PathBuf;

use ava_harness::memory::MemoryType;
use ava_harness::transcript::UserPartition;

use super::{recall_for_task, BRIEF_MAX_CHARS};
use crate::memory::MemoryService;

/// 临时记忆根目录（按测试用例名隔离，结束后清理）。
fn temp_root(case: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ava_butler_membrief_{}_{}",
        std::process::id(),
        case
    ));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[test]
#[serial]
fn empty_store_returns_none() {
    let root = temp_root("empty");
    let memory = MemoryService::new();
    let partition = UserPartition::public(&root);
    assert_eq!(recall_for_task(&memory, &partition, "任意任务", &[]), None);
    fs::remove_dir_all(&root).ok();
}

#[test]
#[serial]
fn no_hit_returns_none() {
    let root = temp_root("no_hit");
    let memory = MemoryService::new();
    let partition = UserPartition::public(&root);
    let store = memory.store_global(&partition).expect("store_global");
    store
        .save(
            "用户偏好",
            MemoryType::User,
            "用户喜欢简洁回复",
            "用户要求所有回复保持简短。",
        )
        .expect("save");
    assert_eq!(
        recall_for_task(&memory, &partition, "构建 rust 项目并跑测试", &[]),
        None
    );
    fs::remove_dir_all(&root).ok();
}

#[test]
#[serial]
fn hit_returns_formatted_brief() {
    let root = temp_root("hit");
    let memory = MemoryService::new();
    let partition = UserPartition::public(&root);
    let store = memory.store_global(&partition).expect("store_global");
    store
        .save(
            "tokio-cancel-safety",
            MemoryType::Project,
            "项目约定 tokio 任务取消需检查 CancellationToken",
            "在本项目中，所有 tokio 后台任务都必须响应取消令牌，避免孤儿任务残留。",
        )
        .expect("save");
    let brief = recall_for_task(&memory, &partition, "处理 tokio 取消问题", &[])
        .expect("任务命中 tokio 关键词，应返回摘要");
    assert!(brief.starts_with("【记忆参考】"));
    assert!(brief.contains("tokio-cancel-safety"));
    assert!(brief.contains("项目约定 tokio 任务取消需检查 CancellationToken"));
    assert!(brief.contains("取消令牌"));
    fs::remove_dir_all(&root).ok();
}

#[test]
#[serial]
fn project_store_recall_hits_butler_lesson() {
    // A2-2 验收路径：butler 会话工作区项目库的 [butler] 教训条目，在
    // 派发同类任务时被召回（即使全局库无任何内容）。
    let root = temp_root("project_recall");
    let memory = MemoryService::new();
    let partition = UserPartition::public(&root);
    let ws = root.join("butler_ws");
    fs::create_dir_all(&ws).expect("workspace dir");
    let store = memory.store_for(&partition, &ws).expect("store_for");
    store
        .save(
            "[butler] 冒烟长循环任务中断后的恢复模式",
            MemoryType::Feedback,
            "default_workspace 冒烟测试 时间戳循环 长任务被中断 smoke-a2-worker1 续派恢复",
            "长循环任务必须用一条后台命令一次跑完并核对行数，避免前台阻塞被中断。",
        )
        .expect("save");
    let brief = recall_for_task(
        &memory,
        &partition,
        "冒烟测试：时间戳循环长任务",
        &[ws.as_path()],
    )
    .expect("项目库教训应被召回");
    // brief 条目格式为 `- {文件名}：{description}{snippet}`——中文标题
    // slug 化后仅剩 ASCII 段，断言以文件名 / description / 正文关键词为准。
    assert!(brief.contains("butler.md"));
    assert!(brief.contains("default_workspace 冒烟测试 时间戳循环"));
    assert!(brief.contains("续派恢复"));
    assert!(brief.contains("一条后台命令一次跑完"));
    fs::remove_dir_all(&root).ok();
}

#[test]
#[serial]
fn project_store_miss_does_not_block_global_hit() {
    // 项目库无命中 / 工作区不存在时，全局库命中仍可注入（单库不阻断）。
    let root = temp_root("mixed");
    let memory = MemoryService::new();
    let partition = UserPartition::public(&root);
    let store = memory.store_global(&partition).expect("store_global");
    store
        .save(
            "tokio-cancel-safety",
            MemoryType::Project,
            "项目约定 tokio 任务取消需检查 CancellationToken",
            "所有 tokio 后台任务都必须响应取消令牌。",
        )
        .expect("save");
    let ghost_ws = root.join("never_created_ws");
    let brief = recall_for_task(
        &memory,
        &partition,
        "处理 tokio 取消问题",
        &[ghost_ws.as_path()],
    )
    .expect("全局库命中应返回摘要");
    assert!(brief.contains("tokio-cancel-safety"));
    fs::remove_dir_all(&root).ok();
}

#[test]
#[serial]
fn brief_is_capped() {
    let root = temp_root("capped");
    let memory = MemoryService::new();
    let partition = UserPartition::public(&root);
    let store = memory.store_global(&partition).expect("store_global");
    let long_body = "关键词重叠".repeat(400);
    store
        .save("超长记忆", MemoryType::Project, "超长正文测试", &long_body)
        .expect("save");
    let brief = recall_for_task(&memory, &partition, "关键词重叠", &[]).expect("应命中");
    assert!(brief.chars().count() <= BRIEF_MAX_CHARS);
    fs::remove_dir_all(&root).ok();
}
