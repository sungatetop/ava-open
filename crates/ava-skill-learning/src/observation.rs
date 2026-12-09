//! 观察存储（JSONL）。

use std::path::{Path, PathBuf};

use crate::types::SkillObservation;

/// 观察存储选项。
#[derive(Debug, Clone, Default)]
pub struct ObservationStoreOptions {
    pub root_dir: Option<PathBuf>,
    pub project_id: Option<String>,
    pub scope: Option<crate::types::SkillLearningScope>,
    pub max_field_length: Option<usize>,
    /// 归档阈值（字节）：观察文件达到该大小后整体归档另起；`None` 用默认 1MB。
    pub archive_threshold_bytes: Option<usize>,
}

const DEFAULT_MAX_FIELD_LENGTH: usize = 5_000;
const DEFAULT_ARCHIVE_THRESHOLD_BYTES: usize = 1_000_000;
/// 观察清理默认时效（30 天）。
pub const DEFAULT_PURGE_MAX_AGE_DAYS: u32 = 30;
/// 单条观察序列化后字节数上限：超过直接丢弃（64KB 单条上限）。
const MAX_SINGLE_OBSERVATION_BYTES: usize = 64 * 1024;
const SECRET_REPLACEMENT: &str = "[REDACTED]";

/// 脱敏正则列表（静态缓存，避免每次调用重新编译）。
fn secret_patterns() -> &'static [regex::Regex] {
    static PATTERNS: std::sync::OnceLock<Vec<regex::Regex>> = std::sync::OnceLock::new();
    PATTERNS.get_or_init(|| {
        vec![
            regex::Regex::new(r"\b(?:sk|sk-ant|sk-proj|xox[baprs])-[A-Za-z0-9_-]{12,}\b").unwrap_or_else(|_| unreachable!()),
            regex::Regex::new(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b").unwrap_or_else(|_| unreachable!()),
            regex::Regex::new(
                r#"\b(?:api[_-]?key|token|secret|password|authorization)\b\s*[:=]\s*["']?[^"',\s}]+"#,
            )
            .unwrap_or_else(|_| unreachable!()),
            regex::Regex::new(r"\bBearer\s+[A-Za-z0-9._~+/=-]{12,}\b").unwrap_or_else(|_| unreachable!()),
        ]
    })
}

/// 学习根目录。
///
/// 优先使用注入的 `root_dir`；否则统一解析数据根目录（`AVA_HOME` 或用户主目录 `.ava-ai`），
/// 遵循平台数据目录约定，禁止自定义环境变量名或临时目录回退。
pub fn get_skill_learning_root(options: Option<&ObservationStoreOptions>) -> PathBuf {
    if let Some(root) = options.and_then(|o| o.root_dir.clone()) {
        return root;
    }
    data_dir().join("skill-learning")
}

/// 解析平台数据根目录：`AVA_HOME` 优先，否则用户主目录下的 `.ava-ai`。
/// 与 `ava-transcript::data_dir()` 行为保持一致（本 crate 不依赖会话级 crate）。
pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("AVA_HOME") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".ava-ai")
}

/// 观察文件路径。
pub fn get_observation_file_path(options: Option<&ObservationStoreOptions>) -> PathBuf {
    let root = get_skill_learning_root(options);
    let is_global = options
        .and_then(|o| o.scope)
        .map(|s| s == crate::types::SkillLearningScope::Global)
        .unwrap_or(false)
        || options
            .and_then(|o| o.project_id.as_deref())
            .map(|id| id == "global")
            .unwrap_or(false);
    if is_global {
        root.join("global").join("observations.jsonl")
    } else {
        let pid = options
            .and_then(|o| o.project_id.clone())
            .unwrap_or_else(|| "default".to_string());
        root.join("projects").join(pid).join("observations.jsonl")
    }
}

/// 对文本做 secret 脱敏 + 长度截断（超长加 sha256 摘要）。
pub fn scrub_text(value: Option<&str>, max_length: usize) -> Option<String> {
    let value = value?;
    let mut scrubbed = value.to_string();
    for pat in secret_patterns() {
        scrubbed = pat.replace_all(&scrubbed, SECRET_REPLACEMENT).into_owned();
    }
    if scrubbed.len() <= max_length {
        return Some(scrubbed);
    }
    let hash = sha256_hex(&scrubbed);
    let preview: String = scrubbed.chars().take(max_length).collect();
    Some(format!(
        "{preview}\n[TRUNCATED length={} sha256={hash}]",
        scrubbed.len()
    ))
}

/// 对观察做脱敏并计算内容指纹（hash 源为脱敏后的
/// event + tool_name + tool_input + tool_output + message_text，`\n` 连接）。
pub fn scrub_observation(mut obs: SkillObservation, max_length: usize) -> SkillObservation {
    obs.tool_input = scrub_text(obs.tool_input.as_deref(), max_length);
    obs.tool_output = scrub_text(obs.tool_output.as_deref(), max_length);
    obs.message_text = scrub_text(obs.message_text.as_deref(), max_length);
    let hash_source = [
        serde_name(obs.event),
        obs.tool_name.as_deref().unwrap_or(""),
        obs.tool_input.as_deref().unwrap_or(""),
        obs.tool_output.as_deref().unwrap_or(""),
        obs.message_text.as_deref().unwrap_or(""),
    ]
    .join("\n");
    obs.content_hash = Some(sha256_hex(&hash_source));
    obs
}

/// 事件类型的 serde 序列化名（snake_case）。
fn serde_name(event: crate::types::ObservationEvent) -> &'static str {
    match event {
        crate::types::ObservationEvent::UserMessage => "user_message",
        crate::types::ObservationEvent::AssistantMessage => "assistant_message",
        crate::types::ObservationEvent::ToolStart => "tool_start",
        crate::types::ObservationEvent::ToolComplete => "tool_complete",
    }
}

fn sha256_hex(value: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(value.as_bytes());
    let out = hasher.finalize();
    out.iter().map(|b| format!("{b:02x}")).collect()
}

/// 追加一条观察（脱敏后写一行 JSON）。
///
/// 写入前先检查观察文件是否达到归档阈值（达到则整体归档另起）；序列化后
/// 超过单条 64KB 上限的观察直接丢弃（返回脱敏结果但不落盘）。
pub fn append_observation(
    obs: SkillObservation,
    options: Option<&ObservationStoreOptions>,
) -> std::io::Result<SkillObservation> {
    let file_path = get_observation_file_path(options);
    if let Some(parent) = file_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    archive_large_observation_file(options)?;

    let max_length = options
        .and_then(|o| o.max_field_length)
        .unwrap_or(DEFAULT_MAX_FIELD_LENGTH);
    let scrubbed = scrub_observation(obs, max_length);
    let mut line = serde_json::to_string(&scrubbed)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    line.push('\n');
    if line.len() > MAX_SINGLE_OBSERVATION_BYTES {
        return Ok(scrubbed);
    }
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file_path)?;
    f.write_all(line.as_bytes())?;
    Ok(scrubbed)
}

/// 逐行读取观察（损坏行容错跳过）。
pub fn read_observations(options: Option<&ObservationStoreOptions>) -> Vec<SkillObservation> {
    let file_path = get_observation_file_path(options);
    let content = match std::fs::read_to_string(&file_path) {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::new();
    for line in content.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(obs) = serde_json::from_str::<SkillObservation>(line) {
            out.push(obs);
        }
    }
    out
}

/// 观察文件达到归档阈值（默认 1MB）时整体归档：rename 到同级
/// `observations.archive/observations-<ts>.jsonl`。返回归档路径。
pub fn archive_large_observation_file(
    options: Option<&ObservationStoreOptions>,
) -> std::io::Result<Option<PathBuf>> {
    let file_path = get_observation_file_path(options);
    let threshold = options
        .and_then(|o| o.archive_threshold_bytes)
        .unwrap_or(DEFAULT_ARCHIVE_THRESHOLD_BYTES);
    let size = match std::fs::metadata(&file_path) {
        Ok(m) => m.len() as usize,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if size < threshold {
        return Ok(None);
    }
    let archive_dir = file_path
        .parent()
        .map(|p| p.join("observations.archive"))
        .unwrap_or_else(|| PathBuf::from("observations.archive"));
    std::fs::create_dir_all(&archive_dir)?;
    let ts = now_iso().replace([':', '.'], "-");
    let archive_path = archive_dir.join(format!("observations-{ts}.jsonl"));
    std::fs::rename(&file_path, &archive_path)?;
    Ok(Some(archive_path))
}

/// 清理超过 `max_age_days` 天的旧观察（按 `timestamp` 判定）。
///
/// 原子重写（tmp + rename）；无法解析 timestamp 的损坏行原样保留。
/// 无可清理项时不重写文件。返回清理条数。
pub fn purge_old_observations(
    max_age_days: u32,
    options: Option<&ObservationStoreOptions>,
) -> std::io::Result<usize> {
    let file_path = get_observation_file_path(options);
    let content = match std::fs::read_to_string(&file_path) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let cutoff = now_ms() - max_age_days as u64 * 24 * 60 * 60 * 1000;
    let mut kept: Vec<&str> = Vec::new();
    let mut purged = 0;
    for line in content.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let parsed = serde_json::from_str::<SkillObservation>(line)
            .ok()
            .map(|o| crate::instinct_store::parse_iso_ms(&o.timestamp));
        if parsed.is_some_and(|ts| ts < cutoff) {
            purged += 1;
        } else {
            kept.push(line);
        }
    }
    if purged == 0 {
        return Ok(0);
    }
    // 原子写：直接覆盖在写一半崩溃时会截断/清空文件，丢失保留的观察。
    let tmp_path = file_path.with_extension(format!("tmp-{}-{cutoff}", std::process::id()));
    std::fs::write(&tmp_path, if kept.is_empty() { String::new() } else { format!("{}\n", kept.join("\n")) })?;
    std::fs::rename(&tmp_path, &file_path)?;
    Ok(purged)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 分析水位文件路径：`<root>/projects/<pid>/analysis-watermark.json`。
///
/// ava 特有：观察持久化到磁盘并跨进程存活，进程重启后若不做水位过滤，
/// 全部历史观察会重新进入分析，导致 heuristic 重复提取、upsert 反复抬升置信度。
/// TS 观察来自内存消息流，无此问题。
pub fn analysis_watermark_path(options: Option<&ObservationStoreOptions>) -> PathBuf {
    let root = get_skill_learning_root(options);
    let pid = options
        .and_then(|o| o.project_id.clone())
        .unwrap_or_else(|| "default".to_string());
    root.join("projects").join(pid).join("analysis-watermark.json")
}

/// 读取已分析水位（最后一条已分析观察的 id）。
pub fn load_analysis_watermark(options: Option<&ObservationStoreOptions>) -> Option<String> {
    let path = analysis_watermark_path(options);
    let content = std::fs::read_to_string(path).ok()?;
    #[derive(serde::Deserialize)]
    struct Watermark {
        last_observation_id: String,
    }
    serde_json::from_str::<Watermark>(&content)
        .ok()
        .map(|w| w.last_observation_id)
}

/// 保存已分析水位（tmp + rename 原子写）。
pub fn save_analysis_watermark(
    last_observation_id: &str,
    options: Option<&ObservationStoreOptions>,
) -> std::io::Result<()> {
    let path = analysis_watermark_path(options);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::json!({ "last_observation_id": last_observation_id });
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&tmp, format!("{json}\n"))?;
    std::fs::rename(&tmp, &path)
}

/// 按水位过滤观察：水位 id 命中文件 → 返回其后的观察（append-only 保证顺序）；
/// 未命中（首次运行 / 文件归档后另起 / 损坏）→ 返回全量。
pub fn filter_after_watermark(
    all: Vec<SkillObservation>,
    watermark: Option<&str>,
) -> Vec<SkillObservation> {
    let Some(watermark) = watermark else {
        return all;
    };
    match all.iter().position(|o| o.id == watermark) {
        Some(idx) => all.into_iter().skip(idx + 1).collect(),
        // 水位 id 不在当前文件：观察文件已被归档另起（主文件只含归档后的
        // 新观察）或被清理——返回全量在两种场景下均正确。
        None => all,
    }
}

fn now_iso() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    crate::instinct::unix_to_iso(secs)
}

/// 判断路径是否在学习存储目录内（防反馈循环）。
pub fn is_inside_skill_learning_storage(cwd: &Path) -> bool {
    let root = get_skill_learning_root(None);
    cwd.starts_with(root)
}

#[cfg(test)]
#[path = "observation_tests.rs"]
mod tests;
