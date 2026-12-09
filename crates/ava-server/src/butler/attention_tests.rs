//! `attention` 模块单元测试（裁决 / 静默时段 / 配额滚动 / 持久化事务）。

use super::{
    parse_hhmm, AttentionState, AttentionStore, BudgetConfig, BudgetLevel, QuietHours, SpendBucket,
    SpendState, Verdict,
};
use serial_test::serial;
use std::fs;

/// 测试统一按公共根分区（未登录语义）。
fn part(dir: &std::path::Path) -> ava_harness::transcript::UserPartition {
    ava_harness::transcript::UserPartition::public(dir)
}

const TODAY: &str = "2026-11-05";

#[test]
#[serial]
fn l1_always_pools() {
    let mut s = AttentionState::default();
    assert_eq!(s.adjudicate("L1", "10:00"), Verdict::Pool("L1 静默素材"));
}

#[test]
#[serial]
fn l2_and_l3_always_deliver_outside_quiet_hours() {
    // 不设日打扰配额：连续多条 L2/L3 一律直发。
    let mut s = AttentionState {
        quiet_hours: Some(QuietHours {
            start: "22:00".to_string(),
            end: "08:00".to_string(),
        }),
        ..AttentionState::default()
    };
    for i in 0..50 {
        let level = if i % 2 == 0 { "L2" } else { "L3" };
        assert_eq!(
            s.adjudicate(level, "10:00"),
            Verdict::Deliver,
            "第 {} 条",
            i + 1
        );
    }
}

#[test]
#[serial]
fn quiet_hours_downgrades_l2_l3_to_pool() {
    let mut s = AttentionState {
        quiet_hours: Some(QuietHours {
            start: "22:00".to_string(),
            end: "08:00".to_string(),
        }),
        ..AttentionState::default()
    };
    assert_eq!(s.adjudicate("L2", "23:30"), Verdict::Pool("静默时段降级"));
    assert_eq!(s.adjudicate("L3", "07:00"), Verdict::Pool("静默时段降级"));
    assert_eq!(
        s.adjudicate("L2", "09:00"),
        Verdict::Deliver,
        "非静默时段正常直发"
    );
}

#[test]
#[serial]
fn quiet_hours_same_day_range() {
    let q = QuietHours {
        start: "12:00".to_string(),
        end: "14:00".to_string(),
    };
    assert!(q.contains("12:00"));
    assert!(q.contains("13:30"));
    assert!(q.contains("14:00"));
    assert!(!q.contains("11:59"));
    assert!(!q.contains("14:01"));
}

#[test]
#[serial]
fn quiet_hours_wraps_midnight() {
    let q = QuietHours {
        start: "22:00".to_string(),
        end: "08:00".to_string(),
    };
    assert!(q.contains("22:00"));
    assert!(q.contains("23:59"));
    assert!(q.contains("00:00"));
    assert!(q.contains("08:00"));
    assert!(!q.contains("08:01"));
    assert!(!q.contains("21:59"));
}

#[test]
#[serial]
fn invalid_quiet_hours_never_matches() {
    let q = QuietHours {
        start: "bad".to_string(),
        end: "08:00".to_string(),
    };
    assert!(!q.contains("23:00"));
    assert!(parse_hhmm("25:00").is_none());
    assert!(parse_hhmm("12:99").is_none());
    assert_eq!(parse_hhmm("23:59"), Some(23 * 60 + 59));
}

#[test]
#[serial]
fn pool_is_bounded() {
    let mut s = AttentionState::default();
    for i in 0..60 {
        s.push_pool(format!("条目 {i}"));
    }
    assert_eq!(s.morning_pool.len(), 50);
    assert_eq!(s.morning_pool[0], "条目 10", "保留最近 50 条");
    assert_eq!(s.morning_pool[49], "条目 59");
}

#[test]
#[serial]
fn store_roundtrip_and_atomic_write() {
    let dir = std::env::temp_dir().join(format!("ava_attention_rw_{}", std::process::id()));
    let store = AttentionStore::new_in(&part(&dir));
    // 缺失文件 → 缺省。
    assert_eq!(store.load(), AttentionState::default());
    // mutate 落盘可读回。
    store
        .mutate(|s| {
            s.kill_switch = true;
            s.push_pool("[L1] 报告".to_string());
            Ok(())
        })
        .expect("mutate 应成功");
    let s = store.load();
    assert!(s.kill_switch);
    assert_eq!(s.morning_pool, vec!["[L1] 报告".to_string()]);
    // tmp 文件清理（原子写不残留）。
    assert!(!dir.join("butler").join("attention.json.tmp").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn store_corrupt_file_falls_back_to_default() {
    let dir = std::env::temp_dir().join(format!("ava_attention_bad_{}", std::process::id()));
    std::fs::create_dir_all(dir.join(crate::butler::BUTLER_DIR)).unwrap();
    std::fs::write(
        dir.join(crate::butler::BUTLER_DIR).join("attention.json"),
        "{oops",
    )
    .unwrap();
    let store = AttentionStore::new_in(&part(&dir));
    assert_eq!(store.load(), AttentionState::default());
    // 损坏文件上的 mutate 能自愈（读回缺省后正常写盘）。
    store
        .mutate(|s| {
            s.kill_switch = true;
            Ok(())
        })
        .expect("mutate 应自愈");
    assert!(store.load().kill_switch);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn mutate_closure_error_aborts_persist() {
    let dir = std::env::temp_dir().join(format!("ava_attention_err_{}", std::process::id()));
    let store = AttentionStore::new_in(&part(&dir));
    let err = store.mutate(|_s| Err("boom".to_string())).unwrap_err();
    assert_eq!(err, "boom");
    // 事务失败不落盘。
    assert!(!dir.join("butler").join("attention.json").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn switch_notice_bypasses_quiet_hours_only_once() {
    // 全静默时段下，切换后的首条汇报仍直发；第二条恢复静默降级。
    let mut s = AttentionState {
        quiet_hours: Some(QuietHours {
            start: "00:00".to_string(),
            end: "23:59".to_string(),
        }),
        switch_notice_pending: true,
        ..AttentionState::default()
    };
    assert_eq!(s.adjudicate("L2", "10:00"), Verdict::Deliver);
    assert!(!s.switch_notice_pending, "豁免只能用一次");
    assert_eq!(s.adjudicate("L2", "10:01"), Verdict::Pool("静默时段降级"));
}

#[test]
#[serial]
fn switch_notice_does_not_wake_l1() {
    let mut s = AttentionState {
        switch_notice_pending: true,
        ..AttentionState::default()
    };
    assert_eq!(s.adjudicate("L1", "10:00"), Verdict::Pool("L1 静默素材"));
    assert!(s.switch_notice_pending, "L1 静默不消费豁免");
}

#[test]
#[serial]
fn legacy_file_without_budget_fields_loads_defaults() {
    let dir = std::env::temp_dir().join(format!("ava_attention_legacy_{}", std::process::id()));
    std::fs::create_dir_all(dir.join(crate::butler::BUTLER_DIR)).unwrap();
    // 旧版 attention.json（含已移除的日配额字段，无 budget / spend）。
    std::fs::write(
        dir.join(crate::butler::BUTLER_DIR).join("attention.json"),
        r#"{"daily_budget":3,"date":"2026-11-05","count":2,"morning_pool":["旧素材"]}"#,
    )
    .unwrap();
    let s = AttentionStore::new_in(&part(&dir)).load();
    assert_eq!(
        s.morning_pool,
        vec!["旧素材".to_string()],
        "其余字段照常读回"
    );
    assert_eq!(s.budget, BudgetConfig::default());
    assert_eq!(s.spend, SpendState::default());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn rollover_resets_spend_only_on_new_day() {
    let mut s = AttentionState {
        spend: SpendState {
            date: TODAY.to_string(),
            dispatches: 4,
            worker_tokens: 900,
            worker_cost_cents: 120,
            worker_minutes: 30,
            worker_tool_calls: 12,
            own_tokens: 700,
            own_cost_cents: 80,
            soft_notified: true,
            hard_notified: true,
        },
        ..AttentionState::default()
    };
    // 同日幂等：不重置。
    s.rollover(TODAY);
    assert_eq!(s.spend.dispatches, 4);
    assert!(s.spend.soft_notified);
    // 跨日：整体归零（含通报位），date 更新。
    s.rollover("2026-11-06");
    assert_eq!(
        s.spend,
        SpendState {
            date: "2026-11-06".to_string(),
            ..SpendState::default()
        }
    );
}

#[test]
#[serial]
fn exceeded_reports_soft_then_hard_by_worst_dimension() {
    let budget = BudgetConfig {
        max_dispatches_per_day: 5,
        soft_cost_cents: 100,
        hard_cost_cents: 300,
        soft_minutes: 60,
        hard_minutes: 120,
    };
    // 未越线。
    assert_eq!(SpendState::default().exceeded(&budget), None);
    // 软：仅成本过软阈值。
    let soft = SpendState {
        worker_cost_cents: 100,
        ..SpendState::default()
    };
    assert_eq!(soft.exceeded(&budget), Some(BudgetLevel::Soft));
    // 硬优先：成本过硬阈值同时时长也过软阈值 → Hard。
    let hard = SpendState {
        worker_cost_cents: 300,
        worker_minutes: 90,
        ..SpendState::default()
    };
    assert_eq!(hard.exceeded(&budget), Some(BudgetLevel::Hard));
    // 派发数达上限即硬（闸门侧 `+1 > max` 拒绝，故到 max 就通报）。
    let dispatch = SpendState {
        dispatches: 5,
        ..SpendState::default()
    };
    assert_eq!(dispatch.exceeded(&budget), Some(BudgetLevel::Hard));
    // 0 维度不限（全 0 档永不复位）。
    let unlimited = BudgetConfig {
        max_dispatches_per_day: 0,
        soft_cost_cents: 0,
        hard_cost_cents: 0,
        soft_minutes: 0,
        hard_minutes: 0,
    };
    assert_eq!(hard.exceeded(&unlimited), None);
}

#[test]
#[serial]
fn consume_dispatch_counts_until_limit_then_rejects() {
    let dir = std::env::temp_dir().join(format!("ava_attention_gate_{}", std::process::id()));
    let store = AttentionStore::new_in(&part(&dir));
    store
        .mutate(|s| {
            s.budget.max_dispatches_per_day = 2;
            Ok(())
        })
        .expect("写预算档");
    assert_eq!(store.consume_dispatch(TODAY), Ok(()));
    assert_eq!(store.consume_dispatch(TODAY), Ok(()));
    // 第 3 次拒绝，且不计数。
    let deny = store.consume_dispatch(TODAY).unwrap_err();
    assert!(deny.contains("2/2"), "拒绝文案应带已用/上限：{deny}");
    assert_eq!(store.load().spend.dispatches, 2);
    // 跨日重置后重新放行。
    assert_eq!(store.consume_dispatch("2026-11-06"), Ok(()));
    assert_eq!(store.load().spend.dispatches, 1);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn consume_dispatch_zero_means_unlimited() {
    let dir = std::env::temp_dir().join(format!("ava_attention_nolimit_{}", std::process::id()));
    let store = AttentionStore::new_in(&part(&dir));
    store
        .mutate(|s| {
            s.budget.max_dispatches_per_day = 0;
            Ok(())
        })
        .expect("写预算档");
    for _ in 0..5 {
        assert_eq!(store.consume_dispatch(TODAY), Ok(()));
    }
    // 不限维度仍照实记账（供简报与设置页展示）。
    assert_eq!(store.load().spend.dispatches, 5);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn record_spend_keeps_own_and_worker_buckets_apart() {
    let dir = std::env::temp_dir().join(format!("ava_attention_spend_{}", std::process::id()));
    let store = AttentionStore::new_in(&part(&dir));
    store
        .record_spend(TODAY, SpendBucket::Own, 100, 7)
        .expect("own 记账");
    store
        .record_spend(TODAY, SpendBucket::Worker, 900, 30)
        .expect("worker 记账");
    store
        .record_spend(TODAY, SpendBucket::Worker, 100, 3)
        .expect("worker 累加");
    let spend = store.load().spend;
    assert_eq!(spend.own_tokens, 100);
    assert_eq!(spend.own_cost_cents, 7);
    assert_eq!(spend.worker_tokens, 1000);
    assert_eq!(spend.worker_cost_cents, 33);
    // 跨日归零（记账前先滚动）。
    store
        .record_spend("2026-11-06", SpendBucket::Own, 5, 1)
        .expect("跨日记账");
    let spend = store.load().spend;
    assert_eq!(spend.date, "2026-11-06");
    assert_eq!((spend.own_tokens, spend.worker_tokens), (5, 0));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn record_worker_session_accumulates_minutes_and_tool_calls() {
    let dir = std::env::temp_dir().join(format!("ava_attention_session_{}", std::process::id()));
    let store = AttentionStore::new_in(&part(&dir));
    store.record_worker_session(TODAY, 12, 4).expect("首笔");
    store.record_worker_session(TODAY, 8, 6).expect("累加");
    let spend = store.load().spend;
    assert_eq!(spend.worker_minutes, 20);
    assert_eq!(spend.worker_tool_calls, 10);
    // 不影响派发数与 token 桶。
    assert_eq!((spend.dispatches, spend.worker_tokens), (0, 0));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn concurrent_mutate_does_not_lose_updates() {
    let dir = std::env::temp_dir().join(format!("ava_attention_conc_{}", std::process::id()));
    let store = AttentionStore::new_in(&part(&dir));
    store.mutate(|_s| Ok(())).expect("初始化落盘");
    // 8 线程 × 25 次自增：无锁 RMW 会丢更新，加锁后必须恰好 200。
    std::thread::scope(|scope| {
        for _ in 0..8 {
            let store = AttentionStore::new_in(&part(&dir));
            scope.spawn(move || {
                for _ in 0..25 {
                    store
                        .mutate(|s| {
                            s.spend.dispatches += 1;
                            Ok(())
                        })
                        .expect("并发 mutate 应成功");
                }
            });
        }
    });
    assert_eq!(store.load().spend.dispatches, 200);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn legacy_machine_file_migrates_into_user_partition() {
    let dir = std::env::temp_dir().join(format!("ava_attention_migrate_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    // 旧机器级文件（含 kill switch 与素材池）。
    std::fs::create_dir_all(dir.join(crate::butler::BUTLER_DIR)).unwrap();
    std::fs::write(
        dir.join(crate::butler::BUTLER_DIR).join("attention.json"),
        r#"{"kill_switch":true,"morning_pool":["旧池条目"]}"#,
    )
    .unwrap();
    let legacy = dir.join(crate::butler::BUTLER_DIR).join("attention.json");
    let partition_file = dir
        .join("users")
        .join("uid-attention-migrate")
        .join(crate::butler::BUTLER_DIR)
        .join("attention.json");

    let user =
        ava_harness::transcript::UserPartition::for_user(&dir, "uid-attention-migrate").unwrap();
    let store = AttentionStore::new_in(&user);
    // 首次 load 触发搬迁：旧状态在分区读取路径下可见。
    let s = store.load();
    assert!(s.kill_switch);
    assert_eq!(s.morning_pool, vec!["旧池条目".to_string()]);
    assert!(partition_file.exists(), "分区文件应已落盘");
    assert!(
        legacy.exists(),
        "复制式搬迁保留旧文件（不与运行中写句柄竞争）"
    );
    // 幂等：删除旧文件后读取仍走分区（搬迁已完成，不回落机器级）。
    fs::remove_file(&legacy).unwrap();
    assert_eq!(store.load().morning_pool, vec!["旧池条目".to_string()]);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn corrupt_legacy_file_is_not_migrated() {
    let dir = std::env::temp_dir().join(format!("ava_attention_migbad_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(crate::butler::BUTLER_DIR)).unwrap();
    std::fs::write(
        dir.join(crate::butler::BUTLER_DIR).join("attention.json"),
        "{oops",
    )
    .unwrap();

    let user =
        ava_harness::transcript::UserPartition::for_user(&dir, "uid-attention-migbad").unwrap();
    let store = AttentionStore::new_in(&user);
    assert_eq!(
        store.load(),
        AttentionState::default(),
        "损坏旧文件不搬迁，回退缺省档"
    );
    assert!(
        !dir.join("users")
            .join("uid-attention-migbad")
            .join(crate::butler::BUTLER_DIR)
            .join("attention.json")
            .exists(),
        "损坏内容不得进入分区"
    );
    let _ = fs::remove_dir_all(&dir);
}
