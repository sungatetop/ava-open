//! instinct 存储（JSON 文件 CRUD）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::instinct::{
    create_instinct, is_contradicting_instinct, normalize_instinct, InstinctCandidate,
    StoredInstinct,
};
use crate::observation::get_skill_learning_root;
use crate::types::{InstinctStatus, ObservationOutcome, SkillLearningScope};

/// upsert 按 instincts 目录串行化的锁表（目录路径 -> 互斥锁）。
/// upsert 的 load→merge→save 序列对并发敏感：多线程同时对同一目录
/// upsert 相同 id 时，后写者会基于过期的 match 快照合并，丢失置信度
/// 更新。按目录粒度加锁即可串行化，且不同项目互不阻塞。
fn upsert_locks() -> &'static Mutex<HashMap<PathBuf, Arc<Mutex<()>>>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 取目录级锁句柄（拿锁前先从注册表 clone Arc，避免长时间持有注册表锁）。
fn dir_lock(dir: &Path) -> Arc<Mutex<()>> {
    let mut locks = upsert_locks()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    locks.entry(dir.to_path_buf()).or_default().clone()
}

/// 存储选项。
#[derive(Debug, Clone, Default)]
pub struct InstinctStoreOptions {
    pub root_dir: Option<PathBuf>,
    pub project_id: Option<String>,
    pub scope: Option<SkillLearningScope>,
}

/// instinct 目录。
pub fn get_instincts_dir(options: Option<&InstinctStoreOptions>) -> PathBuf {
    let root = match options {
        Some(o) => {
            let obs_opts = crate::observation::ObservationStoreOptions {
                root_dir: o.root_dir.clone(),
                project_id: o.project_id.clone(),
                scope: o.scope,
                max_field_length: None,
                archive_threshold_bytes: None,
            };
            get_skill_learning_root(Some(&obs_opts))
        }
        None => get_skill_learning_root(None),
    };
    let is_global = options
        .and_then(|o| o.scope)
        .map(|s| s == SkillLearningScope::Global)
        .unwrap_or(false)
        || options
            .and_then(|o| o.project_id.as_deref())
            .map(|id| id == "global")
            .unwrap_or(false);
    if is_global {
        root.join("global").join("instincts").join("personal")
    } else {
        let pid = options
            .and_then(|o| o.project_id.clone())
            .unwrap_or_else(|| "default".to_string());
        root.join("projects").join(pid).join("instincts").join("personal")
    }
}

fn instinct_path(id: &str, options: Option<&InstinctStoreOptions>) -> PathBuf {
    get_instincts_dir(options).join(format!("{id}.json"))
}

/// 保存一条 instinct（原子写：tmp + rename）。
pub fn save_instinct(
    stored: StoredInstinct,
    options: Option<&InstinctStoreOptions>,
) -> std::io::Result<StoredInstinct> {
    let normalized = normalize_instinct(stored);
    let dir = get_instincts_dir(options);
    std::fs::create_dir_all(&dir)?;
    let target = instinct_path(&normalized.instinct.id, options);
    let tmp = target.with_extension(format!("tmp-{}", std::process::id()));
    let json = serde_json::to_string_pretty(&normalized)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    std::fs::write(&tmp, format!("{json}\n"))?;
    std::fs::rename(&tmp, &target)?;
    Ok(normalized)
}

/// 加载全部 instinct。
pub fn load_instincts(options: Option<&InstinctStoreOptions>) -> Vec<StoredInstinct> {
    let dir = get_instincts_dir(options);
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(content) = std::fs::read_to_string(&path) {
            if let Ok(stored) = serde_json::from_str::<StoredInstinct>(&content) {
                out.push(normalize_instinct(stored));
            }
        }
    }
    out.sort_by(|a, b| a.instinct.id.cmp(&b.instinct.id));
    out
}

/// upsert：按 id 匹配，否则按「相同 trigger + 矛盾 action」匹配合并。
/// 仅本入口持有目录级锁（save_instinct 在锁内被调用，不再重复加锁，
/// 防嵌套死锁）。
pub fn upsert_instinct(
    incoming: StoredInstinct,
    options: Option<&InstinctStoreOptions>,
) -> std::io::Result<StoredInstinct> {
    let dir = get_instincts_dir(options);
    let lock = dir_lock(&dir);
    let _guard = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let existing = load_instincts(options);
    let match_idx = existing.iter().position(|s| {
        s.instinct.id == incoming.instinct.id
            || (s.instinct.trigger.to_lowercase()
                == incoming.instinct.trigger.to_lowercase()
                && is_contradicting_instinct(&s.instinct, &incoming.instinct))
    });

    let Some(idx) = match_idx else {
        return save_instinct(incoming, options);
    };

    let matched = &existing[idx];
    let contradiction = is_contradicting_instinct(&matched.instinct, &incoming.instinct);
    let delta = if contradiction {
        -0.1
    } else {
        match incoming.instinct.evidence_outcome {
            Some(ObservationOutcome::Failure) => -0.05,
            _ => 0.05,
        }
    };
    let next_conf = clamp(matched.instinct.confidence + delta);
    let next_status = resolve_next_status(matched.instinct.status, next_conf, contradiction);

    let mut merged_evidence = matched.instinct.evidence.clone();
    for e in &incoming.instinct.evidence {
        if !merged_evidence.contains(e) {
            merged_evidence.push(e.clone());
        }
    }
    let mut merged_obs = matched.observation_ids.clone().unwrap_or_default();
    if let Some(ids) = &incoming.observation_ids {
        for id in ids {
            if !merged_obs.contains(id) {
                merged_obs.push(id.clone());
            }
        }
    }

    let merged = StoredInstinct {
        instinct: crate::types::Instinct {
            id: matched.instinct.id.clone(),
            trigger: matched.instinct.trigger.clone(),
            action: matched.instinct.action.clone(),
            confidence: next_conf,
            domain: matched.instinct.domain,
            source: matched.instinct.source,
            scope: matched.instinct.scope,
            project_id: matched.instinct.project_id.clone(),
            project_name: matched.instinct.project_name.clone(),
            evidence: merged_evidence,
            evidence_outcome: incoming
                .instinct
                .evidence_outcome
                .or(matched.instinct.evidence_outcome),
            created_at: matched.instinct.created_at.clone(),
            updated_at: now_iso(),
            status: next_status,
        },
        observation_ids: if merged_obs.is_empty() {
            None
        } else {
            Some(merged_obs)
        },
    };
    save_instinct(merged, options)
}

/// 解析下一状态。
fn resolve_next_status(
    current: InstinctStatus,
    next_conf: f64,
    contradiction: bool,
) -> InstinctStatus {
    if contradiction && next_conf < 0.3 {
        return InstinctStatus::ConflictHold;
    }
    if current == InstinctStatus::ConflictHold && next_conf >= 0.5 {
        return InstinctStatus::Active;
    }
    if current == InstinctStatus::Pending && next_conf >= 0.8 {
        return InstinctStatus::Active;
    }
    current
}

const DECAY_PER_WEEK: f64 = 0.02;
const MS_PER_WEEK: u64 = 7 * 24 * 60 * 60 * 1000;

/// 时间衰减（每 7 天 -0.02，仅 pending/active）。返回衰减条数。
pub fn decay_instinct_confidence(
    options: Option<&InstinctStoreOptions>,
) -> std::io::Result<usize> {
    let instincts = load_instincts(options);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let mut decayed = 0;
    for stored in instincts {
        if stored.instinct.status != InstinctStatus::Pending
            && stored.instinct.status != InstinctStatus::Active
        {
            continue;
        }
        let updated_ms = parse_iso_ms(&stored.instinct.updated_at);
        if updated_ms == 0 || now < updated_ms {
            continue;
        }
        let weeks = (now - updated_ms) / MS_PER_WEEK;
        if weeks < 1 {
            continue;
        }
        let delta = -DECAY_PER_WEEK * weeks as f64;
        let next_conf = clamp(stored.instinct.confidence + delta);
        if (next_conf - stored.instinct.confidence).abs() < f64::EPSILON {
            continue;
        }
        let mut updated = stored.clone();
        updated.instinct.confidence = next_conf;
        updated.instinct.updated_at = now_iso();
        save_instinct(updated, options)?;
        decayed += 1;
    }
    Ok(decayed)
}

/// pending instinct 清理默认时效（30 天）。
pub const DEFAULT_PRUNE_PENDING_MAX_AGE_DAYS: u32 = 30;

/// 清理长期停留在 pending 的 instinct：`updated_at` 超过 `max_age_days` 天且状态仍为
/// pending 的记录直接删除。返回被删除的记录列表。
pub fn prune_pending_instincts(
    max_age_days: u32,
    options: Option<&InstinctStoreOptions>,
) -> std::io::Result<Vec<StoredInstinct>> {
    let instincts = load_instincts(options);
    let cutoff = now_ms() - max_age_days as u64 * 24 * 60 * 60 * 1000;
    let mut pruned = Vec::new();
    for stored in instincts {
        if stored.instinct.status != InstinctStatus::Pending {
            continue;
        }
        let updated_ms = parse_iso_ms(&stored.instinct.updated_at);
        if updated_ms == 0 || updated_ms >= cutoff {
            continue;
        }
        let path = instinct_path(&stored.instinct.id, options);
        std::fs::remove_file(&path)?;
        pruned.push(stored);
    }
    Ok(pruned)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 更新单条 instinct 置信度。
pub fn update_confidence(
    instinct_id: &str,
    delta: f64,
    options: Option<&InstinctStoreOptions>,
) -> std::io::Result<Option<StoredInstinct>> {
    let instincts = load_instincts(options);
    let Some(stored) = instincts
        .into_iter()
        .find(|s| s.instinct.id == instinct_id)
    else {
        return Ok(None);
    };
    let mut updated = stored.clone();
    updated.instinct.confidence = clamp(stored.instinct.confidence + delta);
    updated.instinct.updated_at = now_iso();
    let saved = save_instinct(updated, options)?;
    Ok(Some(saved))
}

fn clamp(value: f64) -> f64 {
    crate::instinct::clamp_confidence(value)
}

fn now_iso() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    crate::instinct::unix_to_iso(secs)
}

/// 解析 "YYYY-MM-DDTHH:MM:SSZ"（或带毫秒）为毫秒时间戳；无法解析返回 0。
pub(crate) fn parse_iso_ms(iso: &str) -> u64 {
    // 解析 "YYYY-MM-DDTHH:MM:SSZ" 为毫秒。
    if iso.len() < 19 {
        return 0;
    }
    let y: i64 = iso[0..4].parse().unwrap_or(0);
    let mo: i64 = iso[5..7].parse().unwrap_or(0);
    let d: i64 = iso[8..10].parse().unwrap_or(0);
    let h: i64 = iso[11..13].parse().unwrap_or(0);
    let mi: i64 = iso[14..16].parse().unwrap_or(0);
    let s: i64 = iso[17..19].parse().unwrap_or(0);
    let days = days_from_civil(y, mo as u32, d as u32);
    let secs = days * 86400 + h * 3600 + mi * 60 + s;
    if secs < 0 {
        0
    } else {
        secs as u64 * 1000
    }
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// 便捷：从候选直接 upsert（供运行时观察器使用）。
pub fn upsert_candidate(
    candidate: InstinctCandidate,
    options: Option<&InstinctStoreOptions>,
) -> std::io::Result<StoredInstinct> {
    upsert_instinct(create_instinct(candidate), options)
}

// 供测试构造。
impl StoredInstinct {
    pub fn from_instinct(instinct: crate::types::Instinct) -> Self {
        StoredInstinct {
            instinct,
            observation_ids: None,
        }
    }
}

#[cfg(test)]
#[path = "instinct_store_tests.rs"]
mod tests;
