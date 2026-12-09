//! 投影单元集合：每个子模块一个 [`SessionProjection`](ava_harness::transcript::projection::SessionProjection)
//! 实现（领域只写 fold——单元只描述折叠规则，不含调度与 IO）。

pub mod context_usage;
pub mod turn_stats;
