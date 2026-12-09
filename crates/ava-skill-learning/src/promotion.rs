//! 跨项目晋升：
//! 同一 (trigger, action) 行为模式出现在 ≥2 个项目、平均置信度 ≥0.8 时，
//! 晋升为 global instinct（scope=Global，写入 `global/instincts/personal/`）。

use std::collections::HashMap;
use std::path::Path;

use crate::instinct::StoredInstinct;
use crate::instinct_store::{
    get_instincts_dir, load_instincts, save_instinct, InstinctStoreOptions,
};
use crate::observation::{get_skill_learning_root, ObservationStoreOptions};
use crate::types::{Instinct, InstinctStatus, SkillLearningScope};

/// 晋升阈值：最少出现的不同项目数。
pub const MIN_PROJECTS: usize = 2;
/// 晋升阈值：成员平均置信度。
pub const MIN_AVG_CONFIDENCE: f64 = 0.8;

/// 全局存储的 project_id（instinct_store 以 `project_id = "global"` 定位全局目录）。
const GLOBAL_PROJECT_ID: &str = "global";

/// 列出学习存储下的项目 id（`projects/` 下的目录名；不含 global）。
pub fn list_project_ids(root_dir: Option<&Path>) -> Vec<String> {
    let root = get_skill_learning_root(Some(&ObservationStoreOptions {
        root_dir: root_dir.map(std::path::Path::to_path_buf),
        ..Default::default()
    }));
    let entries = match std::fs::read_dir(root.join("projects")) {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    out.sort();
    out
}

/// 执行跨项目晋升。返回本次新建的 global instinct（幂等：已存在的模式跳过）。
pub fn promote_cross_project(root_dir: Option<&Path>) -> std::io::Result<Vec<StoredInstinct>> {
    // 按 (trigger, action) 归一化分组，收集成员与所属项目。
    let mut groups: HashMap<(String, String), Vec<(String, StoredInstinct)>> = HashMap::new();
    for pid in list_project_ids(root_dir) {
        let opts = InstinctStoreOptions {
            root_dir: root_dir.map(std::path::Path::to_path_buf),
            project_id: Some(pid.clone()),
            ..Default::default()
        };
        for stored in load_instincts(Some(&opts)) {
            let key = (
                stored.instinct.trigger.to_lowercase(),
                stored.instinct.action.to_lowercase(),
            );
            groups.entry(key).or_default().push((pid.clone(), stored));
        }
    }

    // 全局已有集合（幂等跳过依据）。
    let global_opts = InstinctStoreOptions {
        root_dir: root_dir.map(std::path::Path::to_path_buf),
        project_id: Some(GLOBAL_PROJECT_ID.to_string()),
        ..Default::default()
    };
    let existing_global: std::collections::HashSet<(String, String)> = load_instincts(Some(&global_opts))
        .into_iter()
        .map(|s| {
            (
                s.instinct.trigger.to_lowercase(),
                s.instinct.action.to_lowercase(),
            )
        })
        .collect();

    let mut created = Vec::new();
    for ((trigger, action), mut members) in groups {
        if existing_global.contains(&(trigger, action)) {
            continue;
        }
        // 不同项目数达标 + 平均置信度达标。
        let distinct: std::collections::HashSet<&String> = members.iter().map(|(p, _)| p).collect();
        if distinct.len() < MIN_PROJECTS {
            continue;
        }
        let avg = members.iter().map(|(_, s)| s.instinct.confidence).sum::<f64>()
            / members.len() as f64;
        if avg < MIN_AVG_CONFIDENCE {
            continue;
        }
        // 聚合证据（去重合并，保留首次出现顺序）。
        members.sort_by(|a, b| a.1.instinct.id.cmp(&b.1.instinct.id));
        let mut evidence: Vec<String> = Vec::new();
        let mut observation_ids: Vec<String> = Vec::new();
        for (_, s) in &members {
            for e in &s.instinct.evidence {
                if !evidence.contains(e) {
                    evidence.push(e.clone());
                }
            }
            if let Some(ids) = &s.observation_ids {
                for id in ids {
                    if !observation_ids.contains(id) {
                        observation_ids.push(id.clone());
                    }
                }
            }
        }
        let first = &members[0].1.instinct;
        let promoted = StoredInstinct {
            instinct: Instinct {
                id: crate::instinct::build_instinct_id(
                    &first.trigger,
                    &first.action,
                    SkillLearningScope::Global,
                ),
                trigger: first.trigger.clone(),
                action: first.action.clone(),
                confidence: avg,
                domain: first.domain,
                source: first.source,
                scope: SkillLearningScope::Global,
                project_id: None,
                project_name: None,
                evidence,
                evidence_outcome: first.evidence_outcome,
                created_at: first.created_at.clone(),
                updated_at: first.created_at.clone(),
                // 晋升门槛 avg ≥ 0.8，按状态机语义直接 Active。
                status: InstinctStatus::Active,
            },
            observation_ids: if observation_ids.is_empty() {
                None
            } else {
                Some(observation_ids)
            },
        };
        let saved = save_instinct(promoted, Some(&global_opts))?;
        created.push(saved);
    }
    Ok(created)
}

/// 全局 instinct 目录（供管理端点展示）。
pub fn global_instincts_dir(root_dir: Option<&Path>) -> std::path::PathBuf {
    get_instincts_dir(Some(&InstinctStoreOptions {
        root_dir: root_dir.map(std::path::Path::to_path_buf),
        project_id: Some(GLOBAL_PROJECT_ID.to_string()),
        ..Default::default()
    }))
}

#[cfg(test)]
#[path = "promotion_tests.rs"]
mod tests;
