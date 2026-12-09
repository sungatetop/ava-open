//! skill-learning 管理端点（status / observations / instincts / evolve / prune / promote）。
//!
//! 对齐设计文档 Phase 2：`/v1/skill-learning/*`，供 ava-app 设置页「自动学习」Tab 使用。
//! 存储根目录按当前请求的分区派生（`<partition>/skill-learning/`，与运行时写盘一致）；
//! 分析路径固定 heuristic（不消耗 LLM）。

use std::path::{Path, PathBuf};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use ava_harness::transcript::UserPartition;
use ava_server::middleware::Identity;

use crate::SharedState;
use ava_skill_learning::instinct_store::{get_instincts_dir, InstinctStoreOptions};
use ava_skill_learning::observation::{read_observations, ObservationStoreOptions};
use ava_skill_learning::types::InstinctStatus;
use ava_skill_learning::{
    decay_instinct_confidence, list_project_ids, load_instincts, promote_cross_project,
    read_observations as read_all_observations, SkillLearningRuntime,
};

/// 分区内的存储根目录（`<partition>/skill-learning`；crate 的注入式 `root_dir`
/// 直接替换 skill-learning 根，不再追加子目录，与运行时缺省解析保持一致）。
fn root_of(partition: &UserPartition) -> PathBuf {
    partition.skill_learning()
}

fn obs_opts(root: &Path, project_id: Option<&str>) -> ObservationStoreOptions {
    ObservationStoreOptions {
        root_dir: Some(root.to_path_buf()),
        project_id: project_id.map(std::string::ToString::to_string),
        ..Default::default()
    }
}

fn inst_opts(root: &Path, project_id: Option<&str>) -> InstinctStoreOptions {
    InstinctStoreOptions {
        root_dir: Some(root.to_path_buf()),
        project_id: project_id.map(std::string::ToString::to_string),
        ..Default::default()
    }
}

/// GET /v1/skill-learning/status：开关 + 各项目统计。
pub async fn get_status(State(state): State<SharedState>, identity: Identity) -> Json<Value> {
    let sl = state.app_settings.skill_learning_in(identity.partition());
    let root = root_of(identity.partition());
    let projects: Vec<Value> = list_project_ids(Some(&root))
        .into_iter()
        .map(|pid| {
            let observations = read_observations(Some(&obs_opts(&root, Some(&pid))));
            let instincts = load_instincts(Some(&inst_opts(&root, Some(&pid))));
            let active = instincts
                .iter()
                .filter(|s| s.instinct.status == InstinctStatus::Active)
                .count();
            json!({
                "project_id": pid,
                "project_name": observations.first().map(|o| o.project_name.clone()),
                "cwd": observations.first().map(|o| o.cwd.clone()),
                "observations": observations.len(),
                "instincts": instincts.len(),
                "active_instincts": active,
            })
        })
        .collect();
    Json(json!({
        "enabled": sl.get("enabled").and_then(Value::as_bool).unwrap_or(false),
        "backend": sl.get("backend").and_then(Value::as_str).unwrap_or("heuristic"),
        "storage_root": root.display().to_string(),
        "projects": projects,
    }))
}

#[derive(Deserialize)]
pub struct ListQuery {
    project_id: Option<String>,
    limit: Option<usize>,
}

/// GET /v1/skill-learning/observations?project_id=&limit=（新→旧，默认 100 条）。
pub async fn list_observations(identity: Identity, Query(q): Query<ListQuery>) -> Json<Value> {
    let root = root_of(identity.partition());
    let limit = q.limit.unwrap_or(100).min(1000);
    let mut all: Vec<Value> = match q.project_id.as_deref() {
        Some(pid) if pid != "all" => read_all_observations(Some(&obs_opts(&root, Some(pid))))
            .into_iter()
            .map(|o| json!(o))
            .collect(),
        _ => {
            let mut merged = Vec::new();
            for pid in list_project_ids(Some(&root)) {
                for o in read_all_observations(Some(&obs_opts(&root, Some(&pid)))) {
                    merged.push(json!(o));
                }
            }
            merged
        }
    };
    all.sort_by(|a, b| {
        let ta = a["timestamp"].as_str().unwrap_or("");
        let tb = b["timestamp"].as_str().unwrap_or("");
        tb.cmp(ta)
    });
    all.truncate(limit);
    Json(json!({ "observations": all }))
}

/// GET /v1/skill-learning/instincts?project_id=all|global|<pid>。
pub async fn list_instincts(identity: Identity, Query(q): Query<ListQuery>) -> Json<Value> {
    let root = root_of(identity.partition());
    let targets: Vec<String> = match q.project_id.as_deref() {
        Some(pid) if pid != "all" => vec![pid.to_string()],
        _ => {
            let mut all = list_project_ids(Some(&root));
            all.push("global".to_string());
            all
        }
    };
    let mut out = Vec::new();
    for pid in targets {
        for stored in load_instincts(Some(&inst_opts(&root, Some(&pid)))) {
            out.push(json!({
                "project_id": pid,
                "instinct": stored.instinct,
                "observation_ids": stored.observation_ids,
            }));
        }
    }
    Json(json!({ "instincts": out }))
}

#[derive(Deserialize)]
pub struct ProjectBody {
    project_id: Option<String>,
}

/// POST /v1/skill-learning/evolve {project_id}：手动触发 调度（分析+upsert+进化生成）。
/// project_id 缺省 = 全部项目。cwd 取自该项目最近一条观察（聚类生成需要工作区上下文）。
pub async fn evolve(
    identity: Identity,
    body: Option<Json<ProjectBody>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let root = root_of(identity.partition());
    let targets: Vec<String> = match body.as_ref().and_then(|b| b.project_id.clone()) {
        Some(pid) if pid != "all" => vec![pid],
        _ => list_project_ids(Some(&root)),
    };
    let mut processed = 0usize;
    for pid in targets {
        let observations = read_observations(Some(&obs_opts(&root, Some(&pid))));
        let (cwd, project_name) = observations
            .last()
            .map(|o| (o.cwd.clone(), o.project_name.clone()))
            .unwrap_or_else(|| (String::new(), pid.clone()));
        let runtime =
            SkillLearningRuntime::new(pid.clone(), project_name, cwd, Some(root.clone()), false);
        runtime.schedule();
        processed += 1;
    }
    Ok(Json(json!({ "ok": true, "projects_processed": processed })))
}

/// POST /v1/skill-learning/prune {project_id?}：时间衰减 + 清理低置信非活跃 instinct。
pub async fn prune(
    identity: Identity,
    body: Option<Json<ProjectBody>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let root = root_of(identity.partition());
    let targets: Vec<String> = match body.as_ref().and_then(|b| b.project_id.clone()) {
        Some(pid) if pid != "all" && pid != "global" => vec![pid],
        Some(pid) if pid == "global" => vec!["global".to_string()],
        _ => {
            let mut all = list_project_ids(Some(&root));
            all.push("global".to_string());
            all
        }
    };
    let mut decayed = 0usize;
    let mut removed = 0usize;
    for pid in targets {
        let opts = inst_opts(&root, Some(&pid));
        decayed += decay_instinct_confidence(Some(&opts)).unwrap_or(0);
        // 清理：状态非 Pending/Active 且置信度 < 0.3 的 instinct。
        let dir = get_instincts_dir(Some(&opts));
        for stored in load_instincts(Some(&opts)) {
            let droppable = stored.instinct.confidence < 0.3
                && !matches!(
                    stored.instinct.status,
                    InstinctStatus::Pending | InstinctStatus::Active
                );
            if droppable
                && std::fs::remove_file(dir.join(format!("{}.json", stored.instinct.id))).is_ok()
            {
                removed += 1;
            }
        }
    }
    Ok(Json(
        json!({ "ok": true, "decayed": decayed, "removed": removed }),
    ))
}

/// POST /v1/skill-learning/promote：跨项目晋升（≥2 项目、avg ≥0.8 → global）。
pub async fn promote(identity: Identity) -> Result<Json<Value>, (StatusCode, String)> {
    let root = root_of(identity.partition());
    let promoted = promote_cross_project(Some(&root))
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "promoted": promoted })))
}
