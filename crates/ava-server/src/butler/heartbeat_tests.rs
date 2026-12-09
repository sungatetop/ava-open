//! `heartbeat` 模块单元测试（简报组装契约；循环门禁属集成面）。

use super::{
    budget_notice, build_inspection, build_morning_report, dream_ledger_summary, nudge_escalations,
    status_text, truncate_chars, Proposal,
};
use crate::butler::attention::{AttentionState, BudgetConfig, BudgetLevel, SpendState};
use crate::butler::roster::{EscalationEntry, RosterFile, RosterStore, RosterWorker, WorkerStatus};
use serial_test::serial;

/// 固定「当前时刻」（epoch 毫秒），让信号窗口判定可复现。
const NOW_MS: u64 = 1_800_000_000_000;

/// 测试用公共分区（匿名根，`root == data_dir`）。
fn part(root: &std::path::Path) -> ava_harness::transcript::UserPartition {
    ava_harness::transcript::UserPartition::public(root)
}

fn worker(title: &str, status: WorkerStatus, digest: Option<String>) -> RosterWorker {
    RosterWorker {
        session_id: format!("sess-{title}"),
        title: title.to_string(),
        workspace: r#"C:\ws"#.to_string(),
        status,
        approval_policy: crate::butler::roster::ApprovalPolicy::Auto,
        created_at: "2026-11-05T00:00:00Z".to_string(),
        settled_at: None,
        digest,
        fail_reason: None,
        agent_type: None,
        fail_count: 0,
        initiative: None,
    }
}

fn escalation(summary: &str, resolved: bool) -> EscalationEntry {
    EscalationEntry {
        id: format!("esc-{summary}"),
        session_id: "sess-x".to_string(),
        reason_code: "hard_guard".to_string(),
        summary: summary.to_string(),
        created_at: "2026-11-05T00:00:00Z".to_string(),
        resolved,
        nudged_count: 0,
    }
}

#[test]
#[serial]
fn inspection_empty_roster_still_reports() {
    let roster = RosterFile::default();
    let (brief, nudged) = build_inspection(&roster, None, None);
    assert!(nudged.is_empty());
    assert!(brief.starts_with("[心跳巡检]"));
    assert!(brief.contains("无运行中的 worker"));
    assert!(
        brief.contains("禁止仅因收到本简报而向用户发送消息"),
        "简报强制静默条款"
    );
}

#[test]
#[serial]
fn pending_activity_gate() {
    // 空台账：无活动事项，心跳不投递（源头减噪）。
    assert!(!super::has_pending_activity(&RosterFile::default(), NOW_MS));
    // 非终态 worker 或未决升级任一存在即视为有活动。
    let mut roster = RosterFile::default();
    roster
        .workers
        .push(worker("修登录页", WorkerStatus::Running, None));
    assert!(super::has_pending_activity(&roster, NOW_MS));
    let mut roster = RosterFile::default();
    roster.escalations.push(escalation("需要审批", false));
    assert!(super::has_pending_activity(&roster, NOW_MS));
}

#[test]
#[serial]
fn inspection_lists_active_workers_and_pending_escalations() {
    let roster = RosterFile {
        workers: vec![
            worker("修登录页", WorkerStatus::Running, None),
            worker("跑测试", WorkerStatus::Queued, None),
            worker("旧任务", WorkerStatus::Settled, Some("完成 A".to_string())),
        ],
        escalations: vec![
            escalation("高危命令待裁决", false),
            escalation("已处理项", true),
        ],
        revision: 3,
    };
    let (brief, nudged) = build_inspection(&roster, Some("[dream 产物] 测试摘要"), None);
    assert!(brief.contains("运行中 worker 2 个"));
    assert!(brief.contains("修登录页（运行中）"));
    assert!(brief.contains("跑测试（排队）"));
    assert!(!brief.contains("旧任务"), "终态 worker 不入盘点");
    assert!(brief.contains("未决升级 1 项"));
    assert!(
        brief.contains("高危命令待裁决（第 1 次提醒"),
        "未催满条目入催办段并标注次数"
    );
    assert_eq!(
        nudged,
        vec!["esc-高危命令待裁决".to_string()],
        "纳入催办的 id 供投递后递增"
    );
    assert!(brief.contains("完成 A"), "最近结算摘要入简报");
    assert!(
        brief.contains("[dream 产物] 测试摘要"),
        "dream 摘要段入简报"
    );
}

#[test]
#[serial]
fn inspection_skips_nudged_out_and_lists_rest_count() {
    let roster = RosterFile {
        workers: vec![],
        escalations: vec![escalation("已达上限项", false)],
        revision: 1,
    };
    let mut roster = roster;
    roster.escalations[0].nudged_count = 3;
    let (brief, nudged) = build_inspection(&roster, None, None);
    assert!(nudged.is_empty(), "达催办上限的条目不再纳入催办");
    assert!(
        brief.contains("未决升级 1 项（已达催办上限"),
        "仍计入未决总数（转为晨报/用户查阅）"
    );
    assert!(!brief.contains("第 "), "不再逐条提醒");
}

#[test]
#[serial]
fn inspection_caps_nudge_list_at_three_entries() {
    let roster = RosterFile {
        workers: vec![],
        escalations: vec![
            escalation("事项一", false),
            escalation("事项二", false),
            escalation("事项三", false),
            escalation("事项四", false),
        ],
        revision: 1,
    };
    let (brief, nudged) = build_inspection(&roster, None, None);
    assert_eq!(nudged.len(), 3, "催办段最多列 3 条");
    assert!(brief.contains("其余 1 项已达催办上限"), "超额部分仅计数");
}

#[test]
#[serial]
fn nudge_escalations_increments_only_known_ids() {
    let root = std::env::temp_dir().join(format!("ava_butler_nudge_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).ok();
    let store = RosterStore::new_in(&part(&root));
    store
        .mutate(|r| {
            r.escalations.push(escalation("待催办", false));
            Ok(())
        })
        .unwrap();
    nudge_escalations(
        &part(&root),
        &["esc-待催办".to_string(), "esc-不存在".to_string()],
    );
    let roster = store.load().unwrap();
    assert_eq!(roster.escalations[0].nudged_count, 1);
    assert_eq!(
        roster.escalations.len(),
        1,
        "未收录 id 静默跳过，不新增条目"
    );
    std::fs::remove_dir_all(&root).ok();
}

#[test]
#[serial]
fn dream_ledger_missing_or_empty_is_silent() {
    let root = std::env::temp_dir().join(format!("ava_butler_dream_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).ok();
    // 台账不存在 → None（静默）。
    assert_eq!(dream_ledger_summary(&root), None);
    // 空台账 → None。
    std::fs::create_dir_all(root.join(".ava").join("dream")).ok();
    std::fs::write(root.join(".ava").join("dream").join("ledger.md"), "  \n").ok();
    assert_eq!(dream_ledger_summary(&root), None);
    std::fs::remove_dir_all(&root).ok();
}

#[test]
#[serial]
fn dream_ledger_present_yields_summary() {
    let root = std::env::temp_dir().join(format!("ava_butler_dream_hit_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join(".ava").join("dream")).ok();
    std::fs::write(
        root.join(".ava").join("dream").join("ledger.md"),
        "梦境 1：探索异步架构\n梦境 2：重构方案",
    )
    .ok();
    let summary = dream_ledger_summary(&root).expect("非空台账应返回摘要");
    assert!(summary.starts_with("[dream 产物]"));
    assert!(summary.contains(".ava/dream/ledger.md"));
    assert!(summary.contains("梦境 1"));
    std::fs::remove_dir_all(&root).ok();
}

#[test]
#[serial]
fn morning_report_includes_offline_pool_roster_and_escalations() {
    let roster = RosterFile {
        workers: vec![worker("修登录页", WorkerStatus::Running, None)],
        escalations: vec![escalation("发布被拦截", false)],
        revision: 1,
    };
    let brief = build_morning_report(
        &roster,
        45 * 60,
        &["[L2|静默时段降级] 构建完成：产物已就绪".to_string()],
    );
    assert!(brief.starts_with("[晨报]"));
    assert!(brief.contains("45 分钟"));
    assert!(brief.contains("静默素材 1 条"));
    assert!(brief.contains("构建完成"));
    assert!(brief.contains("修登录页"));
    assert!(brief.contains("待升级事项 1 项"));
}

#[test]
#[serial]
fn morning_report_empty_pool_and_idle_roster() {
    let roster = RosterFile::default();
    let brief = build_morning_report(&roster, 40 * 60, &[]);
    assert!(brief.contains("静默素材：无"));
    assert!(brief.contains("无运行中的 worker"));
    assert!(!brief.contains("待升级事项"), "无升级不提示");
}

#[test]
#[serial]
fn morning_report_truncates_long_pool_entries() {
    let roster = RosterFile::default();
    let long = "y".repeat(300);
    let brief = build_morning_report(&roster, 3600, &[long]);
    assert!(brief.contains('…'));
    assert!(brief.chars().count() < 300);
}

#[test]
#[serial]
fn status_text_covers_all_lifecycle_states() {
    assert_eq!(status_text(WorkerStatus::Provisioning), "预创建");
    assert_eq!(status_text(WorkerStatus::Queued), "排队");
    assert_eq!(status_text(WorkerStatus::Running), "运行中");
    assert_eq!(status_text(WorkerStatus::Failed), "失败");
    assert_eq!(status_text(WorkerStatus::Settled), "已结算");
}

#[test]
#[serial]
fn truncate_chars_is_char_safe() {
    assert_eq!(truncate_chars("你好", 10), "你好");
    let out = truncate_chars("你好世界", 3);
    assert_eq!(out.chars().count(), 4);
    assert!(out.ends_with('…'));
}

/// 固定预算档（软 100 分 / 60min，硬 200 分 / 120min，派发上限 20）。
fn attention_with(spend: SpendState) -> AttentionState {
    AttentionState {
        budget: BudgetConfig {
            max_dispatches_per_day: 20,
            soft_cost_cents: 100,
            hard_cost_cents: 200,
            soft_minutes: 60,
            hard_minutes: 120,
        },
        spend,
        ..AttentionState::default()
    }
}

#[test]
#[serial]
fn budget_notice_is_silent_under_threshold() {
    assert!(budget_notice(&attention_with(SpendState::default())).is_none());
    // 管家自身消耗再多也不触发（own 桶不参与判据）。
    let own_heavy = attention_with(SpendState {
        own_tokens: 999_999,
        own_cost_cents: 9_999,
        ..SpendState::default()
    });
    assert!(budget_notice(&own_heavy).is_none());
}

#[test]
#[serial]
fn budget_notice_soft_fires_once_per_day() {
    let soft = attention_with(SpendState {
        worker_minutes: 60,
        ..SpendState::default()
    });
    let (level, brief) = budget_notice(&soft).expect("软阈值应通报");
    assert_eq!(level, BudgetLevel::Soft);
    assert!(brief.contains("[预算阈值]"), "{brief}");
    assert!(brief.contains("请示"), "软阈值只请示不硬停: {brief}");
    // 已通报过：当日静默。
    let soft_done = attention_with(SpendState {
        worker_minutes: 60,
        soft_notified: true,
        ..SpendState::default()
    });
    assert!(budget_notice(&soft_done).is_none());
}

#[test]
#[serial]
fn budget_notice_hard_precedes_soft_and_carries_dual_buckets() {
    let state = attention_with(SpendState {
        dispatches: 3,
        worker_tokens: 12_000,
        worker_cost_cents: 250,
        worker_minutes: 90,
        worker_tool_calls: 42,
        own_tokens: 777,
        own_cost_cents: 9,
        ..SpendState::default()
    });
    let (level, brief) = budget_notice(&state).expect("硬阈值应通报");
    assert_eq!(level, BudgetLevel::Hard, "硬优先于软");
    assert!(brief.contains("[预算超限]"), "{brief}");
    assert!(brief.contains("暂停新的派发"), "硬超限须暂停派发: {brief}");
    assert!(brief.contains("派发 3 次"), "须带台账事实: {brief}");
    assert!(brief.contains("12000 tokens"), "{brief}");
    assert!(brief.contains("90 分钟"), "{brief}");
    assert!(brief.contains("42 次工具调用"), "{brief}");
    assert!(
        brief.contains("管家自身：777 tokens / 9 分"),
        "必须同时给出两个桶: {brief}"
    );
    // 硬已通报：当日不再重复（不回落到软，避免同日二次打扰）。
    let hard_done = attention_with(SpendState {
        worker_cost_cents: 250,
        hard_notified: true,
        ..SpendState::default()
    });
    assert!(budget_notice(&hard_done).is_none());
    // 派发数达上限同样算硬（闸门侧 `+1 > max` 拒绝，故到上限即通报）。
    let dispatch_hit = attention_with(SpendState {
        dispatches: 20,
        ..SpendState::default()
    });
    let (level, _) = budget_notice(&dispatch_hit).expect("派发数达上限应通报");
    assert_eq!(level, BudgetLevel::Hard);
}

#[test]
#[serial]
fn mark_budget_notified_persists_flag() {
    let dir = std::env::temp_dir().join(format!("ava_heartbeat_budget_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    super::mark_budget_notified(&part(&dir), BudgetLevel::Soft);
    assert!(
        crate::butler::attention::AttentionStore::new_in(&part(&dir))
            .load()
            .spend
            .soft_notified
    );
    super::mark_budget_notified(&part(&dir), BudgetLevel::Hard);
    let spend = crate::butler::attention::AttentionStore::new_in(&part(&dir))
        .load()
        .spend;
    assert!(spend.soft_notified && spend.hard_notified);
    let _ = std::fs::remove_dir_all(&dir);
}

// ── 机会提案信号（A3-3） ─────────────────────────────────────────

/// 终态 worker（`created_at` 用 epoch 毫秒，与真实台账同口径）。
fn settled_worker(
    session_id: &str,
    workspace: &str,
    created_ms: u64,
    fail_count: u32,
) -> RosterWorker {
    RosterWorker {
        session_id: session_id.to_string(),
        title: session_id.to_string(),
        workspace: workspace.to_string(),
        status: WorkerStatus::Settled,
        approval_policy: crate::butler::roster::ApprovalPolicy::Auto,
        created_at: created_ms.to_string(),
        settled_at: None,
        digest: Some("done".to_string()),
        fail_reason: None,
        agent_type: None,
        fail_count,
        initiative: None,
    }
}

/// 非终态 worker（`created_at` 用 epoch 毫秒）。
fn running_worker(session_id: &str, created_ms: u64) -> RosterWorker {
    RosterWorker {
        status: WorkerStatus::Running,
        created_at: created_ms.to_string(),
        digest: None,
        settled_at: None,
        ..settled_worker(session_id, r#"C:\ws"#, created_ms, 0)
    }
}

/// 未决升级（`created_at` 用 epoch 毫秒）。
fn old_escalation(summary: &str, created_ms: u64) -> EscalationEntry {
    EscalationEntry {
        id: format!("esc-{summary}"),
        session_id: "sess-x".to_string(),
        reason_code: "hard_guard".to_string(),
        summary: summary.to_string(),
        created_at: created_ms.to_string(),
        resolved: false,
        nudged_count: 0,
    }
}

#[test]
#[serial]
fn failure_signal_needs_two_recent_failures_in_same_workspace() {
    let data_dir = std::env::temp_dir().join(format!("ava_proposal_fail_{}", std::process::id()));
    // 单个失败：不足以归因为策略问题。
    let roster = RosterFile {
        workers: vec![settled_worker("a", r#"C:\ws"#, NOW_MS - 60_000, 1)],
        ..RosterFile::default()
    };
    assert!(super::failure_candidates(&roster, NOW_MS).is_empty());
    assert!(!super::has_pending_activity(&roster, NOW_MS));
    // 同工作空间两个失败：产生提案，且台账门禁放行。
    let roster = RosterFile {
        workers: vec![
            settled_worker("a", r#"C:\ws"#, NOW_MS - 60_000, 1),
            settled_worker("b", r#"C:\ws"#, NOW_MS - 120_000, 2),
        ],
        ..RosterFile::default()
    };
    let candidates = super::failure_candidates(&roster, NOW_MS);
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].fingerprint, r#"repeated_failure:C:\ws"#);
    assert!(
        candidates[0].text.contains("2 个 worker 连续失败"),
        "{:?}",
        candidates[0]
    );
    assert!(
        super::has_pending_activity(&roster, NOW_MS),
        "全终态但连续失败的台账也要放行心跳（否则提案永不产生）"
    );
    // 超 24h 的失败不计；不同工作空间不聚合。
    let stale = RosterFile {
        workers: vec![
            settled_worker("a", r#"C:\ws"#, NOW_MS - 25 * 3_600_000, 1),
            settled_worker("b", r#"C:\ws"#, NOW_MS - 26 * 3_600_000, 1),
        ],
        ..RosterFile::default()
    };
    assert!(super::failure_candidates(&stale, NOW_MS).is_empty());
    let split = RosterFile {
        workers: vec![
            settled_worker("a", r#"C:\ws1"#, NOW_MS - 60_000, 1),
            settled_worker("b", r#"C:\ws2"#, NOW_MS - 60_000, 1),
        ],
        ..RosterFile::default()
    };
    assert!(super::failure_candidates(&split, NOW_MS).is_empty());
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
#[serial]
fn stall_signal_requires_long_run_and_idle_transcript() {
    let data_dir = std::env::temp_dir().join(format!("ava_proposal_stall_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data_dir);
    // 只跑了 30min：不算停滞。
    let young = RosterFile {
        workers: vec![running_worker("a", NOW_MS - 30 * 60_000)],
        ..RosterFile::default()
    };
    assert!(super::stall_candidates(&young, &part(&data_dir), NOW_MS).is_empty());
    // 跑了 3h 但 transcript 缺失（读不到 mtime）：按「不可判」处理，不提案。
    let old = RosterFile {
        workers: vec![running_worker("a", NOW_MS - 180 * 60_000)],
        ..RosterFile::default()
    };
    assert!(
        super::stall_candidates(&old, &part(&data_dir), NOW_MS).is_empty(),
        "transcript 缺失不当作停滞"
    );
    assert!(super::transcript_idle_minutes(&part(&data_dir), "missing").is_none());
    // 停滞本身已被「非终态 worker」覆盖，台账门禁自然放行。
    assert!(super::has_pending_activity(&old, NOW_MS));
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
#[serial]
fn backlog_signal_needs_three_old_unresolved_escalations() {
    let recent = RosterFile {
        escalations: vec![
            old_escalation("a", NOW_MS - 60_000),
            old_escalation("b", NOW_MS - 60_000),
            old_escalation("c", NOW_MS - 60_000),
        ],
        ..RosterFile::default()
    };
    assert!(
        super::backlog_candidates(&recent, NOW_MS).is_empty(),
        "未滞留够 24h 不催批量裁决"
    );
    let two = RosterFile {
        escalations: vec![
            old_escalation("a", NOW_MS - 30 * 3_600_000),
            old_escalation("b", NOW_MS - 30 * 3_600_000),
        ],
        ..RosterFile::default()
    };
    assert!(
        super::backlog_candidates(&two, NOW_MS).is_empty(),
        "不足 3 条"
    );
    let old = RosterFile {
        escalations: vec![
            old_escalation("a", NOW_MS - 30 * 3_600_000),
            old_escalation("b", NOW_MS - 2 * 3_600_000),
            old_escalation("c", NOW_MS - 60_000),
        ],
        ..RosterFile::default()
    };
    let candidates = super::backlog_candidates(&old, NOW_MS);
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].fingerprint, "escalation_backlog:global");
    assert!(
        candidates[0].text.contains("积压 3 项"),
        "{:?}",
        candidates[0]
    );
    assert!(
        candidates[0].text.contains("30 小时"),
        "{:?}",
        candidates[0]
    );
}

#[test]
#[serial]
fn proposal_candidate_skips_fingerprints_already_proposed_today() {
    let data_dir = std::env::temp_dir().join(format!("ava_proposal_dedup_{}", std::process::id()));
    let roster = RosterFile {
        workers: vec![
            settled_worker("a", r#"C:\ws"#, NOW_MS - 60_000, 1),
            settled_worker("b", r#"C:\ws"#, NOW_MS - 60_000, 1),
        ],
        escalations: vec![
            old_escalation("x", NOW_MS - 30 * 3_600_000),
            old_escalation("y", NOW_MS - 30 * 3_600_000),
            old_escalation("z", NOW_MS - 30 * 3_600_000),
        ],
        ..RosterFile::default()
    };
    // 无指纹：优先失败信号（检测顺序）。
    let fresh = AttentionState::default();
    let first = super::proposal_candidate(&roster, &part(&data_dir), &fresh, "2026-11-10", NOW_MS)
        .expect("应产生提案");
    assert_eq!(first.fingerprint, r#"repeated_failure:C:\ws"#);
    // 该指纹今日已提案 → 顺延到下一条信号。
    let mut seen = AttentionState::default();
    seen.proposal_marks.insert(
        r#"repeated_failure:C:\ws"#.to_string(),
        "2026-11-10".to_string(),
    );
    let second = super::proposal_candidate(&roster, &part(&data_dir), &seen, "2026-11-10", NOW_MS)
        .expect("应顺延到下一条信号");
    assert_eq!(second.fingerprint, "escalation_backlog:global");
    // 指纹只对当日生效：昨天的记录不抑制今天。
    let mut yesterday = AttentionState::default();
    yesterday.proposal_marks.insert(
        "escalation_backlog:global".to_string(),
        "2026-11-09".to_string(),
    );
    let third =
        super::proposal_candidate(&roster, &part(&data_dir), &yesterday, "2026-11-10", NOW_MS)
            .expect("昨天的不抑制今天");
    assert_eq!(third.fingerprint, r#"repeated_failure:C:\ws"#);
}

#[test]
#[serial]
fn inspection_appends_proposal_with_authorization_guidance() {
    let roster = RosterFile::default();
    let proposal = Proposal {
        fingerprint: "x".to_string(),
        text: "工作空间 C:\\ws 近 24h 有 2 个 worker 连续失败".to_string(),
    };
    let (brief, _) = build_inspection(&roster, None, Some(proposal.text.as_str()));
    assert!(brief.contains("[机会提案候选] 工作空间"), "{brief}");
    assert!(brief.contains("benefit="), "须给出收益/成本参数: {brief}");
    assert!(brief.contains("suggestion="), "须给出一键委派入口: {brief}");
    assert!(
        brief.contains("不要在本次 run 内直接执行"),
        "提案不是授权: {brief}"
    );
    // 无候选时不出现提案段（不制造噪音）。
    let (plain, _) = build_inspection(&roster, None, None);
    assert!(!plain.contains("[机会提案候选]"));
}

#[test]
#[serial]
fn mark_proposal_persists_tonight_only() {
    let dir = std::env::temp_dir().join(format!("ava_proposal_mark_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    super::mark_proposal(&part(&dir), "repeated_failure:C:\\ws", "2026-11-10");
    let store = crate::butler::attention::AttentionStore::new_in(&part(&dir));
    assert!(store
        .load()
        .proposal_seen("repeated_failure:C:\\ws", "2026-11-10"));
    assert!(!store
        .load()
        .proposal_seen("repeated_failure:C:\\ws", "2026-11-11"));
    // 跨日滚动清掉昨日指纹。
    store
        .mutate(|s| {
            s.rollover("2026-11-11");
            Ok(())
        })
        .expect("rollover");
    assert!(store.load().proposal_marks.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
