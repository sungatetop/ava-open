//! `workspace_switch` — 工作空间切换的即时感知（信件触发）与激活路径读取。
//!
//! 用户切换工作空间时**必须立刻感知**（走信件，不计 token 成本）：前端
//! `PUT /v1/workspaces/active` → `AppState::set_active_workspace` 写入
//! `<AVA_HOME>/active_workspace.json` 后，经 [`deliver_switch`] 组装该空间的
//! 实际情况（会话数 / 进行中 worker / 最近结算）投递 butler，并要求它立刻主动
//! 向用户汇报并询问意图——不是沉默，也不是只回一句「已切换」。
//!
//! 只读感知：激活路径的落盘格式由 [`read_active_workspace`] 统一解析，供提示词
//! 装配（`prompt.rs`）与工具层（`tools/list_workspaces.rs`）共用，避免各处
//! 自行解析造成口径漂移。

use std::path::Path;
use std::sync::Arc;

use ava_harness::transcript::UserPartition;

use crate::sessions::SessionService;
use crate::workspaces::WorkspaceService;

use super::attention::AttentionStore;
use super::heartbeat::{status_text, truncate_chars};
use super::roster::{RosterFile, RosterStore};

/// 当前激活工作空间文件名（`<AVA_HOME>/active_workspace.json`；内容为 JSON
/// 字符串或 `null`）。
pub const ACTIVE_WORKSPACE_FILE: &str = "active_workspace.json";

/// 简报中进行中 worker 的条数上限。
const RUNNING_MAX: usize = 5;

/// 简报中最近结算条目的条数上限。
const RECENT_MAX: usize = 3;

/// 最近结算摘要截断（字符）。
const RECENT_DIGEST_MAX_CHARS: usize = 60;

/// 读取当前激活工作空间路径。
///
/// 文件缺失 / 内容非 JSON / 为 `null` / 空白串一律返回 `None`（视同未选择）。
pub(crate) fn read_active_workspace(data_dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(data_dir.join(ACTIVE_WORKSPACE_FILE)).ok()?;
    let path = serde_json::from_str::<Option<String>>(&raw).ok()??;
    let trimmed = path.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// 路径比较键：canonicalize（路径存在时）→ 剥离 Windows verbatim 前缀 →
/// 分隔符统一为 `/` → 去尾部 `/` → Windows 下小写（文件系统大小写不敏感）。
fn path_key(raw: &str) -> String {
    let path = Path::new(raw);
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy();
    let cleaned = ava_harness::transcript::strip_verbatim_prefix(&text);
    let unified = cleaned.replace('\\', "/");
    let trimmed = unified.trim_end_matches('/');
    if cfg!(windows) {
        trimmed.to_lowercase()
    } else {
        trimmed.to_string()
    }
}

/// 台账时间戳（epoch 毫秒串）解析；非法值按 0 计（排序仍稳定）。
fn millis(ts: &str) -> u64 {
    ts.trim().parse().unwrap_or(0)
}

/// 两个路径是否指向同一工作空间（容忍 Windows 大小写、斜杠与 verbatim 前缀差异）。
pub(crate) fn same_workspace(a: &str, b: &str) -> bool {
    path_key(a) == path_key(b)
}

/// 组装工作空间切换简报（信件正文；纯函数便于单测）。
///
/// - `name`：注册表中的工作空间名（未注册为 `None`）；
/// - `session_count`：注册表统计的会话数（未注册为 `None`）；
/// - `running`：该空间下非终态 worker 的 `(标题, 状态文案)`；
/// - `recent`：该空间下最近结算 worker 的 `(标题, 摘要)`（摘要按 60 字截断）。
pub(crate) fn build_switch_brief(
    name: Option<&str>,
    path: &str,
    session_count: Option<usize>,
    running: &[(String, String)],
    recent: &[(String, String)],
) -> String {
    let label = match name {
        Some(name) => format!("工作空间「{name}」（{path}）"),
        None => format!("工作空间（{path}，尚未在注册表中登记）"),
    };
    let mut brief = format!("[工作空间切换] 用户刚切换到{label}。");
    match session_count {
        Some(count) => brief.push_str(&format!("该工作空间现有 {count} 个会话。")),
        None => brief.push_str("该工作空间的会话数未知。"),
    }
    if running.is_empty() {
        brief.push_str("\n进行中的子任务：无。");
    } else {
        brief.push_str(&format!("\n进行中的子任务 {} 个：", running.len()));
        for (title, status) in running {
            brief.push_str(&format!("\n- {title}（{status}）"));
        }
    }
    if recent.is_empty() {
        brief.push_str("\n最近完成：无结算记录。");
    } else {
        brief.push_str(&format!("\n最近完成 {} 条：", recent.len()));
        for (title, digest) in recent {
            brief.push_str(&format!(
                "\n- {title}：{}",
                truncate_chars(digest, RECENT_DIGEST_MAX_CHARS)
            ));
        }
    }
    brief.push_str(
        "\n用户刚进入这个项目，很可能想了解或推进那里的事：请立刻用 \
         send_message_to_user(level=\"L2\") 以第一人称（2-4 句）主动汇报这里的实际情况\
         （会话数、进行中的子任务、最近完成），并问用户想了解什么、要推进什么。\
         不要沉默，也不要只回一句「已切换」。",
    );
    brief
}

/// 投递「工作空间切换」信件。
///
/// kill switch 开启（抑制一切主动行为）或 butler 会话不存在时静默返回 `Ok(())`；
/// 台账读取失败退化为空清单（切换感知不因台账损坏而丢失）。
pub async fn deliver_switch(
    svc: &Arc<SessionService>,
    workspaces: &WorkspaceService,
    partition: &UserPartition,
    path: &str,
) -> Result<(), String> {
    if AttentionStore::new_in(partition).load().kill_switch {
        tracing::debug!("kill switch 开启，工作空间切换信件跳过");
        return Ok(());
    }
    let Some(butler_id) = svc.find_session_id_by_type(partition, super::BUTLER_SESSION_TYPE) else {
        return Ok(());
    };
    let matched = workspaces
        .list(partition)
        .into_iter()
        .find(|info| same_workspace(&info.path, path));
    let (name, session_count) = match &matched {
        Some(info) => (Some(info.name.as_str()), Some(info.session_count)),
        None => (None, None),
    };
    let roster = RosterStore::new_in(partition).load().unwrap_or_else(|err| {
        tracing::warn!(error = %err, "工作空间切换读取台账失败，简报退化为空清单");
        RosterFile::default()
    });
    // 台账是 HashMap，迭代顺序不稳定：显式排序后再截断，保证简报里的
    // 「进行中」按派发先后、「最近完成」按结算时间倒序，而不是随机抽几条。
    let mut active: Vec<&super::roster::RosterWorker> = roster
        .workers
        .iter()
        .filter(|w| !w.status.is_terminal() && same_workspace(&w.workspace, path))
        .collect();
    active.sort_by_key(|w| millis(&w.created_at));
    let running: Vec<(String, String)> = active
        .into_iter()
        .take(RUNNING_MAX)
        .map(|w| (w.title.clone(), status_text(w.status).to_string()))
        .collect();
    let mut done: Vec<&super::roster::RosterWorker> = roster
        .workers
        .iter()
        .filter(|w| w.status.is_terminal() && same_workspace(&w.workspace, path))
        .collect();
    done.sort_by_key(|w| std::cmp::Reverse(w.settled_at.as_deref().map_or(0, millis)));
    let recent: Vec<(String, String)> = done
        .into_iter()
        .take(RECENT_MAX)
        .map(|w| {
            let digest = w
                .digest
                .clone()
                .or_else(|| w.fail_reason.clone())
                .unwrap_or_default();
            (w.title.clone(), digest)
        })
        .collect();
    let brief = build_switch_brief(name, path, session_count, &running, &recent);
    super::letter::deliver(svc, &butler_id, brief).await?;
    // 切换是用户主动行为：随即的那条 L2/L3 汇报不该被静默时段压进素材池
    // （否则用户切过去后看不到任何回应）。置位一次豁免标记，由
    // `AttentionState::adjudicate` 消费后清除。
    if let Err(err) = AttentionStore::new_in(partition).mutate(|s| {
        s.switch_notice_pending = true;
        Ok(())
    }) {
        tracing::warn!(error = %err, "工作空间切换豁免标记落盘失败（汇报仍按常规配额裁决）");
    }
    Ok(())
}

#[cfg(test)]
#[path = "workspace_switch_tests.rs"]
mod tests;
