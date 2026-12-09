//! # ava-server 持久化桥（bridges）
//!
//! harness `AgentEvent` 流 ↔ `ava-transcript` JSONL 的双向桥（设计：
//! `docs/ava-server/design/ava-m6-transcript-bridge-design.md`）。harness 契约零改动：
//! 落盘血缘 uuid 由桥侧生成（[`ava_harness::transcript::next_uuid`]）。
//!
//! - [`history`]：读桥——transcript items 水合为 `Vec<AgentMessage>`，
//!   供 `assembly::assemble` 装配 `AgentContext.messages`；
//! - [`transcript`]：写桥——`AgentEvent` 流在消息落定边界逐条落盘
//!   （`TranscriptBridge::sink` 作为 `run_agent_loop` 的 EventSink 消费方）；
//! - [`approval`]：审批桥——`before_tool_call` 钩子组装为会话审批流
//!   （设计：`docs/ava-server/design/ava-m7-approval-design.md`，M10 装配切换）；
//! - [`subagent`]：子代理事件桥——主 run 事件流合成 `subagent_started/progress/done`
//!   领域事件（1:1 前端契约，设计：`docs/ava-server/modules/subagent/ava-m9-subagent-design.md` §4.2）。

pub mod approval;
pub mod history;
pub mod subagent;
pub mod transcript;
