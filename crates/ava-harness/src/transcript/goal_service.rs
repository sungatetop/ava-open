//! Goal 服务层：目标命令单入口（CAS → 门禁 → append，对齐 dsh command-goal）。
//!
//! 所有目标变更经 [`commit_transition`] 收敛：seed（v:1 → v:2 一次性迁移，
//! 幂等）→ 写锁内重折 → CAS 期望引用校验 → 业务门禁（迁移白名单 / 轮次
//! 闸门）→ append 事件。服务层把 [`GoalRejection`] 翻译为 [`GoalCommandError`]
//! 语义分类，宿主层（`routes/goal` / `goal_tool` / `ava-cli` 斜杠命令）映射
//! 各自的错误面；全部宿主均以本层为唯一入口，不得绕过直写事件流。

use std::fmt;

use super::goal::{
    GoalBlockCode, GoalBlocker, GoalCommitOutcome, GoalError, GoalEvent, GoalFold, GoalOp,
    GoalPhase, GoalRef, GoalRejection, GoalSnapshot, GoalStore, GoalTransition,
};

/// 目标文案长度上限（与 CLI / 前端约束对齐）。
pub const MAX_OBJECTIVE_CHARS: usize = 4000;

/// 目标命令错误（服务层语义分类；路由层据此映射 HTTP 状态码）。
#[derive(Debug)]
pub enum GoalCommandError {
    /// 目标不存在。
    NoGoal,
    /// CAS 失败：期望引用与当前不符（并发修改；`None` = 目标已清除或不存在）。
    StaleRef {
        /// 提示用当前引用（竞态下仅参考，以重读为准）。
        current: Option<GoalRef>,
    },
    /// create 时已存在活跃目标（active / paused / blocked）。
    AlreadyExists {
        /// 当前活跃目标。
        current: GoalSnapshot,
    },
    /// 违反迁移白名单。
    InvalidTransition {
        /// 被拒的操作。
        op: GoalOp,
        /// 当前相位。
        from: GoalPhase,
    },
    /// resume 被拒：轮次已耗尽（需编辑目标开启新一轮）。
    ResumeExhausted {
        /// 已开始轮次。
        rounds: u32,
        /// 轮次上限。
        max: u32,
    },
    /// 请求参数非法（objective / message / max_goal_rounds 校验）。
    BadRequest(String),
    /// 存储层错误（事件流损坏 / IO / 无会话绑定）。
    Store(GoalError),
}

impl fmt::Display for GoalCommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoGoal => write!(f, "no active goal"),
            Self::StaleRef { current: Some(current) } => {
                write!(f, "stale goal ref (current revision {})", current.revision)
            }
            Self::StaleRef { current: None } => write!(f, "goal no longer exists"),
            Self::AlreadyExists { current } => {
                write!(f, "goal already exists: {}", current.objective)
            }
            Self::InvalidTransition { op, from } => {
                write!(f, "goal cannot {} from {}", op.as_str(), from.label())
            }
            Self::ResumeExhausted { rounds, max } => {
                write!(f, "goal rounds exhausted ({rounds}/{max})")
            }
            Self::BadRequest(msg) => write!(f, "{msg}"),
            Self::Store(err) => write!(f, "goal store: {err}"),
        }
    }
}

impl std::error::Error for GoalCommandError {}

/// 目标命令结果。
#[derive(Debug)]
pub enum GoalCommandOutcome {
    /// 已应用变更（携带新快照）。
    Updated(GoalSnapshot),
    /// 已清除（tombstone 落盘）。
    Cleared,
}

/// 读取当前目标（`None` = 无目标）；纯 legacy 流自动 seed 迁移。
pub fn goal_view(store: &GoalStore) -> Result<Option<GoalSnapshot>, GoalCommandError> {
    store.seed_legacy().map_err(GoalCommandError::Store)?;
    store.snapshot().map_err(GoalCommandError::Store)
}

/// 新建目标（`max_goal_rounds` 轮次上限；对已完成目标覆盖开启新一轮）。
pub fn create_goal(
    store: &GoalStore,
    objective: &str,
    max_goal_rounds: u32,
    expected: Option<&GoalRef>,
) -> Result<GoalCommandOutcome, GoalCommandError> {
    let objective = validate_objective(objective)?;
    if max_goal_rounds == 0 {
        return Err(GoalCommandError::BadRequest(
            "max_goal_rounds must be greater than 0".into(),
        ));
    }
    commit_transition(store, expected, |fold| {
        if let Some(cur) = fold.snapshot() {
            if cur.phase != GoalPhase::Complete {
                return Err(GoalRejection::DuplicateGoal);
            }
        }
        Ok(GoalTransition::Snapshot {
            op: GoalOp::Create,
            goal: GoalSnapshot::create(objective, max_goal_rounds),
        })
    })
}

/// 编辑目标文案（保留相位与轮次；complete 相位不可编辑）。
pub fn edit_goal(
    store: &GoalStore,
    objective: &str,
    expected: Option<&GoalRef>,
) -> Result<GoalCommandOutcome, GoalCommandError> {
    let objective = validate_objective(objective)?;
    commit_transition(store, expected, |fold| {
        let cur = fold.snapshot().ok_or(GoalRejection::MissingGoal)?;
        if cur.phase == GoalPhase::Complete {
            return Err(GoalRejection::InvalidTransition {
                op: GoalOp::Edit,
                from: GoalPhase::Complete,
                to: GoalPhase::Complete,
            });
        }
        let mut next = next_revision(cur);
        next.objective = objective;
        Ok(GoalTransition::Snapshot { op: GoalOp::Edit, goal: next })
    })
}

/// 暂停目标（仅 active）。
pub fn pause_goal(
    store: &GoalStore,
    expected: Option<&GoalRef>,
) -> Result<GoalCommandOutcome, GoalCommandError> {
    commit_transition(store, expected, |fold| {
        let cur = fold.snapshot().ok_or(GoalRejection::MissingGoal)?;
        if cur.phase != GoalPhase::Active {
            return Err(GoalRejection::InvalidTransition {
                op: GoalOp::Pause,
                from: cur.phase,
                to: GoalPhase::Paused,
            });
        }
        let mut next = next_revision(cur);
        next.phase = GoalPhase::Paused;
        Ok(GoalTransition::Snapshot { op: GoalOp::Pause, goal: next })
    })
}

/// 恢复目标（active / paused / blocked → active；轮次耗尽被拒）。
pub fn resume_goal(
    store: &GoalStore,
    expected: Option<&GoalRef>,
) -> Result<GoalCommandOutcome, GoalCommandError> {
    commit_transition(store, expected, |fold| {
        let cur = fold.snapshot().ok_or(GoalRejection::MissingGoal)?;
        let mut next = next_revision(cur);
        next.phase = GoalPhase::Active;
        next.blocked_reason = None;
        Ok(GoalTransition::Snapshot { op: GoalOp::Resume, goal: next })
    })
}

/// 完成目标（终态；create 覆盖开启新一轮）。
pub fn complete_goal(
    store: &GoalStore,
    expected: Option<&GoalRef>,
) -> Result<GoalCommandOutcome, GoalCommandError> {
    commit_transition(store, expected, |fold| {
        let cur = fold.snapshot().ok_or(GoalRejection::MissingGoal)?;
        if cur.phase == GoalPhase::Complete {
            return Err(GoalRejection::InvalidTransition {
                op: GoalOp::Complete,
                from: GoalPhase::Complete,
                to: GoalPhase::Complete,
            });
        }
        let mut next = next_revision(cur);
        next.phase = GoalPhase::Complete;
        next.blocked_reason = None;
        Ok(GoalTransition::Snapshot { op: GoalOp::Complete, goal: next })
    })
}

/// 阻塞目标（active → blocked，携带原因；连续阻塞判停由 continuation 层驱动）。
pub fn block_goal(
    store: &GoalStore,
    code: GoalBlockCode,
    message: &str,
    expected: Option<&GoalRef>,
) -> Result<GoalCommandOutcome, GoalCommandError> {
    let message = message.trim().to_string();
    if message.is_empty() {
        return Err(GoalCommandError::BadRequest(
            "block message must not be empty".into(),
        ));
    }
    commit_transition(store, expected, |fold| {
        let cur = fold.snapshot().ok_or(GoalRejection::MissingGoal)?;
        if cur.phase != GoalPhase::Active {
            return Err(GoalRejection::InvalidTransition {
                op: GoalOp::Block,
                from: cur.phase,
                to: GoalPhase::Blocked,
            });
        }
        let mut next = next_revision(cur);
        next.phase = GoalPhase::Blocked;
        next.blocked_reason = Some(GoalBlocker { code, message });
        Ok(GoalTransition::Snapshot { op: GoalOp::Block, goal: next })
    })
}

/// 清除目标（tombstone 落盘；无目标被拒）。
pub fn clear_goal(store: &GoalStore, expected: Option<&GoalRef>) -> Result<(), GoalCommandError> {
    commit_transition(store, expected, |fold| {
        let cur = fold.snapshot().ok_or(GoalRejection::ClearWithoutGoal)?;
        Ok(GoalTransition::Clear { cleared: cur.goal_ref() })
    })?;
    Ok(())
}

/// 目标文案校验：trim 非空且不超过 [`MAX_OBJECTIVE_CHARS`]。
fn validate_objective(objective: &str) -> Result<String, GoalCommandError> {
    let trimmed = objective.trim();
    if trimmed.is_empty() {
        return Err(GoalCommandError::BadRequest(
            "goal objective must not be empty".into(),
        ));
    }
    let chars = trimmed.chars().count();
    if chars > MAX_OBJECTIVE_CHARS {
        return Err(GoalCommandError::BadRequest(format!(
            "goal objective is too long ({chars} chars; limit {MAX_OBJECTIVE_CHARS})"
        )));
    }
    Ok(trimmed.to_string())
}

/// 命令提交单入口：seed → commit（闭包内 CAS 校验 → 构造 transition）→
/// 错误翻译 → 结果映射。
fn commit_transition<F>(
    store: &GoalStore,
    expected: Option<&GoalRef>,
    build: F,
) -> Result<GoalCommandOutcome, GoalCommandError>
where
    F: FnOnce(&GoalFold) -> Result<GoalTransition, GoalRejection>,
{
    // 迁移期：纯 legacy 流先 seed 成 v:2 事件链（幂等；v:2 已存在即跳过）。
    store.seed_legacy().map_err(GoalCommandError::Store)?;
    match store.commit(|fold| {
        check_expected_ref(fold, expected)?;
        build(fold).map(Some)
    }) {
        Ok(GoalCommitOutcome::Applied { event }) => Ok(match event {
            GoalEvent::Snapshot { goal, .. } => GoalCommandOutcome::Updated(goal),
            GoalEvent::Clear { .. } => GoalCommandOutcome::Cleared,
        }),
        // 服务层闭包恒产生 transition，Unchanged 不可达。
        Ok(GoalCommitOutcome::Unchanged) => {
            unreachable!("goal service transitions are always applied")
        }
        Err(err) => Err(map_goal_error(store, err)),
    }
}

/// CAS 期望引用校验：`None` 放行；与当前 fold 引用不符 → `RefMismatch`。
fn check_expected_ref(fold: &GoalFold, expected: Option<&GoalRef>) -> Result<(), GoalRejection> {
    match expected {
        None => Ok(()),
        Some(expected) if fold.goal_ref().as_ref() == Some(expected) => Ok(()),
        Some(_) => Err(GoalRejection::RefMismatch),
    }
}

/// 基于 `revision+1` 的变更产物快照（CAS 声明）。
fn next_revision(cur: &GoalSnapshot) -> GoalSnapshot {
    let mut next = cur.clone();
    next.revision += 1;
    next
}

fn map_goal_error(store: &GoalStore, err: GoalError) -> GoalCommandError {
    match err {
        GoalError::Denied(rejection) => map_rejection(store, rejection),
        other => GoalCommandError::Store(other),
    }
}

/// 业务拒绝翻译（StaleRef / AlreadyExists 携带重折取得的当前引用作提示）。
fn map_rejection(store: &GoalStore, rejection: GoalRejection) -> GoalCommandError {
    match rejection {
        GoalRejection::MissingGoal | GoalRejection::ClearWithoutGoal => GoalCommandError::NoGoal,
        GoalRejection::RefMismatch | GoalRejection::IdMismatch => {
            GoalCommandError::StaleRef { current: current_ref(store) }
        }
        GoalRejection::DuplicateGoal => match current_snapshot(store) {
            Some(current) => GoalCommandError::AlreadyExists { current },
            None => GoalCommandError::Store(GoalError::Denied(GoalRejection::DuplicateGoal)),
        },
        GoalRejection::InvalidTransition { op, from, .. } => {
            GoalCommandError::InvalidTransition { op, from }
        }
        GoalRejection::ResumeExhausted { rounds, max } => {
            GoalCommandError::ResumeExhausted { rounds, max }
        }
        other => GoalCommandError::Store(GoalError::Denied(other)),
    }
}

fn current_ref(store: &GoalStore) -> Option<GoalRef> {
    store.fold().ok().and_then(|fold| fold.goal_ref())
}

fn current_snapshot(store: &GoalStore) -> Option<GoalSnapshot> {
    store.fold().ok().and_then(|fold| fold.snapshot().cloned())
}

#[cfg(test)]
#[path = "goal_service_tests.rs"]
mod tests;
