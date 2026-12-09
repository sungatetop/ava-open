//! `meter`（MeterState 双投影状态机）单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn append_sample_append_projects_anchor_plus_delta() {
    // 时序约定：sample 先于同事件入面折叠——请求表面（user 100）先入账并采样，
    // 响应（assistant 50）在采样后入账 → 投影 = 锚点 + 其后账面增量。
    let mut m = MeterState::default();
    m.fold(&SurfaceEvent::Append { seq: 0, price: 100 });
    m.sample(UsageSample { pressure_tokens: 1_000 });
    assert_eq!(m.pressure(), Some(1_000));
    m.fold(&SurfaceEvent::Append { seq: 1, price: 50 });
    assert_eq!(m.projected(), 1_000 + 50);
}

#[test]
fn replace_deducts_range_and_accounts_summary_immediately() {
    // 压缩提交瞬间投影即下降（验收②），无需等待下一次响应实测。
    let mut m = MeterState::default();
    for seq in 0..5u64 {
        m.fold(&SurfaceEvent::Append { seq, price: 100 });
    }
    m.sample(UsageSample { pressure_tokens: 500 });
    assert_eq!(m.projected(), 500);
    // 替换 [0..2]（300）为摘要（80）：surface 500 → 280。
    m.fold(&SurfaceEvent::Replace { from_seq: 0, to_seq: 2, summary_price: 80 });
    assert_eq!(m.projected(), 280);
    // 被替换消息价清零：再次 Replace 不重复扣减。
    m.fold(&SurfaceEvent::Replace { from_seq: 0, to_seq: 2, summary_price: 0 });
    assert_eq!(m.projected(), 280);
}

#[test]
fn offload_delta_adjusts_surface_by_difference() {
    // 图片卸载：差价立即反映（1000 → 100，delta −900）。
    let mut m = MeterState::default();
    m.fold(&SurfaceEvent::Append { seq: 0, price: 1_000 });
    m.sample(UsageSample { pressure_tokens: 1_000 });
    m.fold(&SurfaceEvent::OffloadDelta { delta: -900 });
    assert_eq!(m.projected(), 100);
}

#[test]
fn no_anchor_falls_back_to_surface_absolute() {
    // 无锚点（run 首轮/恢复）：投影 = 账本绝对值（overhead 由调用方注入）。
    let mut m = MeterState::default();
    assert_eq!(m.projected(), 0);
    m.fold(&SurfaceEvent::Append { seq: 0, price: 700 });
    m.fold(&SurfaceEvent::Append { seq: 1, price: 300 });
    assert_eq!(m.projected(), 1_000);
}

#[test]
fn projection_floors_at_zero() {
    // 锚点陈旧 + 大额扣减（如压缩 + 卸载叠加）：投影饱和回 0，不为负。
    let mut m = MeterState::default();
    m.fold(&SurfaceEvent::Append { seq: 0, price: 100 });
    m.sample(UsageSample { pressure_tokens: 100 });
    m.fold(&SurfaceEvent::OffloadDelta { delta: -1_000 });
    assert_eq!(m.projected(), 0);
}

#[test]
fn replace_out_of_range_is_safe_on_cold_meter() {
    // meter 冷启动（恢复会话未重放账本）：被替换消息无在账价 → 扣减 0、
    // 只入摘要价，账本不因越界漂移。
    let mut m = MeterState::default();
    m.fold(&SurfaceEvent::Replace { from_seq: 0, to_seq: 9, summary_price: 80 });
    assert_eq!(m.projected(), 80);
}

#[test]
fn prune_reprices_single_seq_keeping_price_table_consistent() {
    // 工具结果裁剪重定价（D5）：surface 按差价修正（1_000 → 1_200 中裁掉 800），
    // 在账价表同步更新为重估价——E2 前进判据（range_price）与后续折叠 Replace
    // 扣减基于重估价，不因清零副作用失真。
    let mut m = MeterState::default();
    m.fold(&SurfaceEvent::Append { seq: 0, price: 1_000 });
    m.fold(&SurfaceEvent::Append { seq: 1, price: 200 });
    m.sample(UsageSample { pressure_tokens: 1_200 });
    m.fold(&SurfaceEvent::Prune { seq: 0, price: 200 });
    assert_eq!(m.projected(), 400);
    assert_eq!(m.range_price(0, 0), 200, "价表持重估价（区别于 Replace 清零）");
    // 幂等入账形态：同一 seq 再次 Prune 同价 → surface 不变。
    m.fold(&SurfaceEvent::Prune { seq: 0, price: 200 });
    assert_eq!(m.projected(), 400);
    // 后续折叠扣减重估价：折叠 [0,0]（200）为摘要（50）→ 400 − 200 + 50。
    m.fold(&SurfaceEvent::Replace { from_seq: 0, to_seq: 0, summary_price: 50 });
    assert_eq!(m.projected(), 250);
}

#[test]
fn prune_out_of_range_is_safe_on_cold_meter() {
    // meter 冷启动：无 Append 在账 → 旧价按 0 计，直接以重估价入账（越界钳制，
    // 与 Replace 语义一致；重放日志完整时 Appends 先于 Prunes）。
    let mut m = MeterState::default();
    m.fold(&SurfaceEvent::Prune { seq: 7, price: 300 });
    assert_eq!(m.projected(), 300);
    assert_eq!(m.range_price(7, 7), 300);
}

#[test]
fn surface_events_roundtrip_through_serde() {
    // F 阶段持久化（transcript 重放）依赖事件 serde 形态稳定。
    let events = vec![
        SurfaceEvent::Append { seq: 3, price: 128 },
        SurfaceEvent::Replace { from_seq: 0, to_seq: 2, summary_price: 64 },
        SurfaceEvent::OffloadDelta { delta: -900 },
        SurfaceEvent::Prune { seq: 3, price: 32 },
    ];
    let json = serde_json::to_string(&events).unwrap();
    assert_eq!(serde_json::from_str::<Vec<SurfaceEvent>>(&json).unwrap(), events);
}

#[test]
fn range_price_sums_closed_interval_with_clamping() {
    // 闭区间合计：[1, 3] = 2 + 3 + 4（seq 价各为 seq+1 便于辨认）。
    let mut m = MeterState::default();
    for seq in 0..5u64 {
        m.fold(&SurfaceEvent::Append { seq, price: seq as u32 + 1 });
    }
    assert_eq!(m.range_price(1, 3), 2 + 3 + 4);
    // Replace 清零段返回 0（前进判据冷启动兜底路径的数据形态）。
    m.fold(&SurfaceEvent::Replace { from_seq: 1, to_seq: 3, summary_price: 9 });
    assert_eq!(m.range_price(1, 3), 0);
    assert_eq!(m.range_price(0, 0), 1);
    // 越界钳制（同 Replace）：空账本 / 超长区间均安全。
    assert_eq!(MeterState::default().range_price(0, 9), 0);
    assert_eq!(m.range_price(3, u64::MAX), 5);
}
