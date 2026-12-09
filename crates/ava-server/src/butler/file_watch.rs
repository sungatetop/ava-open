//! `file_watch` — FileWatchSource（设计 §5.4 P2 事件源，对齐 B7 fire-and-forget）：
//! 监听登记路径的文件系统变更，30s 防抖窗口内聚合去重为一条「[文件变更]」简报
//! 投递 butler（`send_delegated`）。
//!
//! 配置（`<AVA_HOME>/butler/watch.json`，运维侧手改，服务重启生效）：
//! `{ "enabled": true, "paths": ["<绝对路径>"] }`；缺省 enabled=false 且
//! paths 为空——P2 事件源默认关闭。姿态：不建队列/重试/去重，投递丢失的
//! 后果 = 该次变更不唤醒（心跳补偿），at-least-once 诚实标注。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::seat::SeatOwner;
use crate::sessions::SessionService;

/// 防抖聚合窗口（设计 §5.4：并发防抖走 inbox 既有排队，源侧只做窗口聚合）。
pub(crate) const DEBOUNCE_WINDOW: Duration = Duration::from_secs(30);
/// 简报中列出的变更路径上限（超出汇总计数）。
const MAX_LISTED_PATHS: usize = 8;
/// 单路径显示截断（字符）。
const PATH_MAX_CHARS: usize = 80;

/// watch.json 配置（`<AVA_HOME>/butler/watch.json`）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WatchConfig {
    /// 是否启用文件监听源（默认关闭）。
    #[serde(default)]
    pub enabled: bool,
    /// 监听路径（绝对路径；递归监听目录）。
    #[serde(default)]
    pub paths: Vec<String>,
}

impl WatchConfig {
    /// 读取 watch.json（缺失/解析失败 → 缺省关闭，不阻断装配）。
    pub fn load(data_dir: &Path) -> Self {
        std::fs::read_to_string(data_dir.join(super::BUTLER_DIR).join("watch.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }
}

/// 启动 FileWatchSource（main 装配期调用；配置未启用时静默跳过）。
/// 座位分区显式传入（P5）：配置读机器级 `butler/watch.json`，kill switch 读分区。
pub fn spawn(svc: Arc<SessionService>, butler_session_id: String, seat: Arc<SeatOwner>) {
    let config = WatchConfig::load(seat.partition().data_dir());
    if !config.enabled || config.paths.is_empty() {
        tracing::info!("FileWatchSource 未启用（watch.json 缺省关闭）");
        return;
    }
    tokio::spawn(async move {
        if let Err(err) = watch_loop(svc, butler_session_id, seat, config).await {
            tracing::warn!(error = %err, "FileWatchSource 异常退出（fire-and-forget，不重放）");
        }
    });
}

/// 监听循环：notify 事件 → mpsc 汇聚 → 防抖窗口聚合 → kill switch 门禁 → 投递。
async fn watch_loop(
    svc: Arc<SessionService>,
    butler_session_id: String,
    seat: Arc<SeatOwner>,
    config: WatchConfig,
) -> Result<(), String> {
    let partition = Arc::new(seat.partition().clone());
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let mut watcher: RecommendedWatcher =
        notify::recommended_watcher(move |res: Result<Event, notify::Error>| {
            let Ok(event) = res else { return };
            // 仅关注内容变更类事件（create/modify/remove），忽略纯访问与元数据噪声。
            if !matches!(
                event.kind,
                EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
            ) {
                return;
            }
            for path in event.paths {
                let _ = tx.send(path.display().to_string());
            }
        })
        .map_err(|e| e.to_string())?;
    for raw in &config.paths {
        let path = PathBuf::from(raw);
        if !path.exists() {
            tracing::warn!(path = %raw, "watch 路径不存在，跳过");
            continue;
        }
        watcher
            .watch(&path, RecursiveMode::Recursive)
            .map_err(|e| format!("watch {raw} 失败: {e}"))?;
        tracing::info!(path = %raw, "FileWatchSource 已监听");
    }

    loop {
        // 座位失效（切号/登出）：旧座位的后台循环退出，避免继续读写旧分区。
        if !seat.is_active() {
            tracing::info!("座位已失效，FileWatchSource 退出");
            return Ok(());
        }
        // 首个事件开启聚合窗口；窗口内事件持续收集。
        let first = rx.recv().await;
        let Some(first) = first else {
            return Ok(());
        };
        let deadline = tokio::time::Instant::now() + DEBOUNCE_WINDOW;
        let mut paths = vec![first];
        while let Ok(Some(p)) = tokio::time::timeout_at(deadline, rx.recv()).await {
            paths.push(p);
        }
        let brief = build_briefing(&paths);
        // kill switch 门禁（对齐心跳：置位时不唤醒 butler）。
        if super::attention::AttentionStore::new_in(&partition)
            .load()
            .kill_switch
        {
            tracing::info!("kill switch 生效，文件变更简报已抑制");
            continue;
        }
        match super::letter::deliver(&svc, &butler_session_id, brief).await {
            Ok(()) => tracing::info!(changed = paths.len(), "文件变更简报已投递但ler"),
            Err(err) => {
                tracing::warn!(error = %err, "文件变更简报投递失败（不重试，心跳补偿）")
            }
        }
    }
}

/// 聚合简报：去重路径，列出前若干条（截断），超出汇总计数。
fn build_briefing(paths: &[String]) -> String {
    let mut seen: Vec<&str> = Vec::new();
    for p in paths {
        let p = p.as_str();
        if !seen.contains(&p) {
            seen.push(p);
        }
    }
    let mut brief = format!("[文件变更] 监听路径发生 {} 处变更：", seen.len());
    for (i, p) in seen.iter().take(MAX_LISTED_PATHS).enumerate() {
        if i > 0 {
            brief.push('、');
        }
        let truncated: String = p.chars().take(PATH_MAX_CHARS).collect();
        brief.push_str(&truncated);
    }
    if seen.len() > MAX_LISTED_PATHS {
        brief.push_str(&format!("（另有 {} 处略）", seen.len() - MAX_LISTED_PATHS));
    }
    brief.push('\n');
    brief.push_str(
        "请判断是否需要关注：与进行中任务相关则继续跟进（send_message_to_session），无关则静默。",
    );
    brief
}

#[cfg(test)]
#[path = "file_watch_tests.rs"]
mod tests;
