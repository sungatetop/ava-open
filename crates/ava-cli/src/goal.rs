//! `/goal` 目标状态机 — 实现已下沉至 `ava-transcript`。
//!
//! 本模块仅作再导出（re-export），使 `ava-cli` 的 `/goal` 指令与引擎共用
//! `ava-transcript::goal` 的**唯一权威**实现，避免会话层各 crate 各自维护。

pub use ava_harness::transcript::goal::*;