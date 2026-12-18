//! 表面账本与双投影（重构方案阶段 A，S1「一个账本、一个投影、一个数」）。
//!
//! 把「显示与门控各算各的、靠 max 兜底」重构为「一个账本、一个投影、一个数」：
//! - **账本**（surface）：消息面一切变更经 [`SurfaceEvent`] 表达，账面价 = 各消息
//!   shadow price（确定性启发式定价，见 [`pricing`]）之和；
//! - **锚点**（pressure）：供应商实测 usage 采样（prompt 侧 = input + cache_read +
//!   cache_write），采样瞬间冻结当前账面为 `sampled_surface`；
//! - **投影**（projected）：`pressure + surface − sampled_surface`——「下一个请求
//!   的 prompt 会是多大」的唯一数，显示与门控共用；压缩 `Replace` 的差价立即
//!   反映，无需等待下一次响应实测。
//!
//! 时序约定（对齐 dsh）：usage 采样先于同事件入面折叠——锚定在「该次请求看到
//! 的表面」上；响应自身与其后增量的价差存活不足一个 step，下次采样重锚。
//!
//! 定价即估计，系统性低估/高估都无妨：误差在下次实测采样即被差分清零
//! （dsh 已验证的哲学）。`seq` = 消息在全史 vector 中的稳定索引（全史只追加
//! 不删除，压缩经边界投影不动 vector），与压缩边界的 index 同一坐标系。

mod pricing;
pub use pricing::{
    approx_message_tokens, approx_messages_tokens, estimate_json_text_tokens, estimate_overhead,
    estimate_text_classified, estimate_text_tokens, estimate_tool_result_tokens,
    image_estimate_tokens,
};
// 图片 token 估算封顶常量唯一权威在 image_budget（ADR-016 D5），此处 re-export
// 维持既有导入路径兼容。
pub use crate::tools::IMAGE_TOKEN_ESTIMATE;

use serde::{Deserialize, Serialize};

/// 表面事件：消息面的一切变更都经此表达，账本与消息面同源。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SurfaceEvent {
    /// 消息入面：落账价 = shadow price（启发式估算，见 [`pricing`]）。
    /// `seq` = 消息在全史 vector 中的稳定索引。
    Append { seq: u64, price: u32 },
    /// 压缩替换：闭区间 `[from_seq, to_seq]`（全史索引）的账面价确定性扣减，
    /// 摘要以自身 shadow price 入账（摘要 user 消息为视图占位，不入全史 seq）。
    Replace { from_seq: u64, to_seq: u64, summary_price: u32 },
    /// 图片卸载重定价差价：offload 后账面按确定性差价立即修正
    /// （offload 作用于投影视图，view→全史 seq 映射在溢出路径不可靠，
    /// 故以差价而非 seq 精确事件表达——实现裁定的记录）。
    OffloadDelta { delta: i64 },
    /// 工具结果裁剪重定价（dsh compaction/prune shadow-price 同源）：单条
    /// 消息经 head/tail 裁剪后账面价重估为 `price`（surface 按差价修正，
    /// 在账价表同步更新——E2 前进判据与后续折叠扣减基于重估价）。
    /// seq 精确：裁剪作用于可见视图，view→seq 映射可靠（与 OffloadDelta
    /// 差价形式的差异裁定见各自文档）。
    Prune { seq: u64, price: u32 },
}

/// usage 采样：供应商实测锚点（prompt 侧 = input + cache_read + cache_write）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsageSample {
    pub pressure_tokens: u32,
}

/// 双投影账本状态机（显示与门控共用的唯一数据源）。
#[derive(Debug, Default, Clone)]
pub struct MeterState {
    pressure: Option<u32>,
    surface: i64,
    sampled_surface: u32,
    /// 各 seq 的在账价格（`Replace` 确定性扣减的数据源）。
    price_by_seq: Vec<u32>,
}

impl MeterState {
    /// 折叠一个表面事件（Append 加、Replace/Offload 按差价扣）。
    pub fn fold(&mut self, event: &SurfaceEvent) {
        match event {
            SurfaceEvent::Append { seq, price } => {
                let seq = *seq as usize;
                if seq >= self.price_by_seq.len() {
                    self.price_by_seq.resize(seq + 1, 0);
                }
                self.price_by_seq[seq] = *price;
                self.surface += *price as i64;
            }
            SurfaceEvent::Replace { from_seq, to_seq, summary_price } => {
                // 越界钳制：meter 冷启动（恢复会话未重放）时被替换消息无在账价，
                // 扣减为 0、只入摘要价——账本绝不为负漂移引入偏差。
                let from = (*from_seq as usize).min(self.price_by_seq.len());
                let to = (*to_seq as usize + 1).min(self.price_by_seq.len());
                let replaced: u32 = self.price_by_seq[from..to].iter().sum();
                for price in &mut self.price_by_seq[from..to] {
                    *price = 0;
                }
                self.surface += *summary_price as i64 - replaced as i64;
            }
            SurfaceEvent::OffloadDelta { delta } => self.surface += delta,
            SurfaceEvent::Prune { seq, price } => {
                let seq = *seq as usize;
                // 越界钳制：账本冷启动（该 seq 无 Append 在账）时旧价按 0 计，
                // 与 Replace 的越界语义一致（重放日志完整时 Appends 先于 Prunes）。
                if seq >= self.price_by_seq.len() {
                    self.price_by_seq.resize(seq + 1, 0);
                }
                let old = self.price_by_seq[seq];
                self.price_by_seq[seq] = *price;
                self.surface += *price as i64 - old as i64;
            }
        }
    }

    /// usage 采样（时序约定：先于同事件入面折叠，见模块文档）。
    pub fn sample(&mut self, usage: UsageSample) {
        self.pressure = Some(usage.pressure_tokens);
        self.sampled_surface = self.surface.max(0) as u32;
    }

    /// 「下一个请求的 prompt 会是多大」——显示与门控共用的唯一数。
    ///
    /// 有锚点：`pressure + surface − sampled_surface`（实测 + 其后账面增量）；
    /// 无锚点（run 首轮/刚压缩/恢复）：账本绝对值兜底，overhead 由调用方注入。
    pub fn projected(&self) -> u32 {
        match self.pressure {
            Some(p) => (p as i64 + self.surface - self.sampled_surface as i64).max(0) as u32,
            None => self.surface.max(0) as u32,
        }
    }

    /// 最近一次实测锚点（`None` = 尚无采样）。
    pub fn pressure(&self) -> Option<u32> {
        self.pressure
    }

    /// 闭区间 `[from_seq, to_seq]` 的在账价合计（压缩「摘要必须前进」判据的
    /// 被折叠区间价数据源）。越界钳制语义同 [`SurfaceEvent::Replace`]：账本
    /// 冷启动（区间无在账价）返回 0，由调用方以本地近似估算兜底。
    pub fn range_price(&self, from_seq: u64, to_seq: u64) -> u32 {
        let from = (from_seq as usize).min(self.price_by_seq.len());
        let to = (to_seq.saturating_add(1) as usize).min(self.price_by_seq.len());
        self.price_by_seq[from..to].iter().sum()
    }
}

#[cfg(test)]
#[path = "meter_tests.rs"]
mod tests;
