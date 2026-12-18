//! v:1 → v:2 一次性迁移 seed（crate 内部设施，不对外导出）。
//!
//! 会话绑定 GoalStore 的权威源是 v:2 事件流；历史数据以两种 legacy 形态存在：
//! 1. 会话 transcript 内的 v:1 payload（旧 GoalState JSON / `null` tombstone）；
//! 2. 工作区级 `goal.json`（旧直读写形态，无事件流载体）。
//!
//! [`GoalStore::seed_legacy`] 把两者转写为 v:2 事件链（create → 按 legacy 状态
//! 追加 pause / block / complete），幂等判据 = 事件流中出现过任何 v:2 事件
//! （含 tombstone）：v:2 存在即永不 seed，防止 v:1 复活已清除的目标。

use std::path::Path;

use super::legacy::{GoalStatus, MAX_GOAL_TURNS};
use super::{
    apply_event, append_notice_line, check_event, fold_goal_transcript, goal_write_lock, legacy,
    now_millis, GoalBlockCode, GoalBlocker, GoalError, GoalEvent, GoalFold, GoalOp, GoalPhase,
    GoalSnapshot, GoalStore,
};

impl GoalStore {
    /// 一次性迁移 seed：纯 legacy 数据 → v:2 事件链（幂等）。
    ///
    /// 跳过条件（任一满足即返回）：快照非空 / 流中有 v:2 事件（含 tombstone）。
    /// 会话流内有 v:1 payload → 按 `last_notice_payload` 投影转写；完全空流 →
    /// 尝试导入工作区级旧 `goal.json`（一次性归属迁移，rename 作标记防重入）。
    /// 工作区级 GoalStore（无会话绑定）无事件流载体，直接跳过。
    pub fn seed_legacy(&self) -> Result<(), GoalError> {
        let transcript_path = self.require_transcript()?;
        let lock = goal_write_lock(&self.path);
        let _guard = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let fold = fold_goal_transcript(&transcript_path)?;
        // v:2 权威已存在（含仅剩 tombstone 的已清除流）：永不 seed。
        if fold.snapshot().is_some() || fold.v2_event_seen() {
            return Ok(());
        }
        if fold.legacy_payload_seen() {
            let payload =
                crate::transcript::last_notice_payload(&transcript_path, super::GOAL_EVENT_SUBTYPE);
            let state = payload
                .as_deref()
                .and_then(legacy::project_goal_payload)
                .filter(|state| !state.objective.trim().is_empty());
            match state {
                Some(state) => write_legacy_events(&transcript_path, &state),
                // 末条为 v:1 `null` tombstone（已清除）或空目标：无需 seed。
                None => Ok(()),
            }
        } else {
            self.seed_workspace_goal(&transcript_path)
        }
    }

    /// 导入工作区级旧 `goal.json`（会话流完全为空时的一次性归属迁移）。
    ///
    /// 工作区级 goal 无会话归属（`projects/<project-dir>/goal.json`），而 v:2
    /// 权威流按会话隔离；首个触达本服务的会话把它认领进自己的事件流，原文件
    /// rename 为 `goal.json.legacy-migrated`（文件级标记，防重复导入）。
    fn seed_workspace_goal(&self, transcript_path: &Path) -> Result<(), GoalError> {
        let Some(sid_dir) = self.path.parent() else {
            return Ok(());
        };
        let Some(base) = sid_dir.parent() else {
            return Ok(());
        };
        let ws_goal = base.join("goal.json");
        let bytes = match std::fs::read(&ws_goal) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(GoalError::Io(e)),
        };
        let Ok(state) = serde_json::from_slice::<legacy::GoalState>(&bytes) else {
            // 旧文件不可解析：忽略（保留原文件不动，由用户自行处理）。
            return Ok(());
        };
        if state.objective.trim().is_empty() {
            return Ok(());
        }
        write_legacy_events(transcript_path, &state)?;
        // rename 失败无害：seed 幂等判据是流内容（v:2 已存在即跳过），
        // 旧文件残留仅多占一个文件。
        let _ = std::fs::rename(&ws_goal, base.join("goal.json.legacy-migrated"));
        Ok(())
    }
}

/// legacy [`legacy::GoalState`] → v:2 事件链（create + 按状态追加），逐条
/// 校验后 append（与 fold 回放同一校验路径，保证链严格合法）。
fn write_legacy_events(transcript_path: &Path, state: &legacy::GoalState) -> Result<(), GoalError> {
    let mut events = Vec::new();
    let mut goal = GoalSnapshot::create(state.objective.clone(), MAX_GOAL_TURNS);
    events.push(GoalEvent::Snapshot { op: GoalOp::Create, goal: goal.clone(), ts: 0 });
    match state.status {
        // Active / Disarmed：仅 create（Disarmed 是进程本地激活态，不入 v:2 流）。
        GoalStatus::Active | GoalStatus::Disarmed => {}
        GoalStatus::Paused => {
            goal.phase = GoalPhase::Paused;
            goal.revision += 1;
            events.push(GoalEvent::Snapshot { op: GoalOp::Pause, goal, ts: 0 });
        }
        GoalStatus::Blocked => {
            goal.phase = GoalPhase::Blocked;
            goal.revision += 1;
            goal.blocked_reason = Some(GoalBlocker {
                code: GoalBlockCode::model_reported(),
                message: state
                    .last_block_reason
                    .clone()
                    .unwrap_or_else(|| "legacy blocked state".into()),
            });
            events.push(GoalEvent::Snapshot { op: GoalOp::Block, goal, ts: 0 });
        }
        GoalStatus::MaxTurns => {
            goal.phase = GoalPhase::Blocked;
            goal.revision += 1;
            goal.blocked_reason = Some(GoalBlocker {
                code: GoalBlockCode::round_limit(),
                message: format!("reached legacy max turns ({MAX_GOAL_TURNS})"),
            });
            events.push(GoalEvent::Snapshot { op: GoalOp::Block, goal, ts: 0 });
        }
        GoalStatus::Complete => {
            goal.phase = GoalPhase::Complete;
            goal.revision += 1;
            goal.blocked_reason = None;
            events.push(GoalEvent::Snapshot { op: GoalOp::Complete, goal, ts: 0 });
        }
    }
    let ts = now_millis();
    let mut replay = GoalFold::default();
    for event in events {
        let event = with_ts(event, ts);
        check_event(&replay, &event).map_err(GoalError::Denied)?;
        apply_event(&mut replay, &event).map_err(GoalError::Corrupt)?;
        let payload = serde_json::to_string(&event)
            .map_err(|e| GoalError::Io(std::io::Error::other(e.to_string())))?;
        append_notice_line(transcript_path, &payload)?;
    }
    Ok(())
}

/// 统一事件时间戳（seed 是一次性批量写入，同一 ts 即可）。
fn with_ts(event: GoalEvent, ts: u64) -> GoalEvent {
    match event {
        GoalEvent::Snapshot { op, goal, .. } => GoalEvent::Snapshot { op, goal, ts },
        GoalEvent::Clear { cleared, .. } => GoalEvent::Clear { cleared, ts },
    }
}
