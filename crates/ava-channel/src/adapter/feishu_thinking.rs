//! 飞书思考流式预览状态机：thinking blockquote、正文与工具状态行同卡片组合。
//!
//! 组合语义原语（blockquote 形态、`\n\n---\n\n` 分隔、状态行单行替换、
//! thinking 尾部截断 ≤1200 字节、emoji 归一映射）已提取至渠道无关的
//! [`super::compose`]（飞书 / 钉钉共用），本模块经 `pub(super) use`
//! 再导出保持 `feishu.rs` 导入路径不变。
//!
//! [`StreamState`] 为单个目标的流式卡片状态（卡片消息 id + 当前后端 +
//! 幂等供给器 + 节流锚点 + 思考/正文累积文本 + 当前状态行），由
//! [`super::FeishuAdapter`] 按 target_id 持有，`clear_stream_state` 时
//! 随条目一并清理。

use std::time::Instant;

use super::feishu_cardkit::CardKitIds;
use super::{truncate_utf8, STREAM_CARD_MAX_TEXT};

// 组合原语再导出：本模块内部引用 + feishu.rs 经 `super::feishu_thinking::`
// 导入（路径不变，行为零变化）。
pub(super) use super::compose::{compose_card_text, thinking_display, tool_status_line};

/// 流式卡片后端：CardKit 实体（幂等增量）或 message.patch 整卡降级。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum StreamingBackend {
    /// CardKit 实体路径：`card_id` 为卡片实体 id（独立于所在消息 id）。
    CardKit {
        /// 卡片实体 id（PUT elements / PATCH settings / DELETE 端点目标）。
        card_id: String,
    },
    /// 降级路径：对所在消息整卡 PATCH（实体创建/更新失败后进入，
    /// 本回合不再重试 CardKit）。
    MessagePatch,
}

/// 降级决议：CardKit 实体路径任一步失败 → 降级为 message.patch 整卡路径；
/// 已降级（MessagePatch）返回 `None`（无更下一级，本回合不重试 CardKit）。
pub(super) fn degrade_backend(backend: &StreamingBackend) -> Option<StreamingBackend> {
    match backend {
        StreamingBackend::CardKit { .. } => Some(StreamingBackend::MessagePatch),
        StreamingBackend::MessagePatch => None,
    }
}

/// 单个目标的流式卡片状态。
#[derive(Debug, Clone)]
pub(super) struct StreamState {
    /// 流式卡片所在消息 id（PATCH 更新目标；CardKit 路径下是引用实体的
    /// 消息 id，降级后直接对其整卡 PATCH）。
    pub(super) card_id: String,
    /// 当前后端（CardKit 实体 / message.patch 降级）。
    pub(super) backend: StreamingBackend,
    /// CardKit 幂等供给器（仅 CardKit 后端消费；降级后停用但保留计数）。
    pub(super) ids: CardKitIds,
    /// 上次更新时间（500ms 节流锚点；正文/思考增量共用）。
    pub(super) last_update: Instant,
    /// 建卡成功时刻（note 收尾页脚的耗时起点）。
    pub(super) started_at: Instant,
    /// 累积思考文本（ReasoningDelta 追加；display-only，不落会话）。
    pub(super) thinking: String,
    /// 累积正文文本（AssistantDelta 追加；finish 时被最终答案全量覆盖）。
    pub(super) answer: String,
    /// 当前工具状态行（单行替换式：ToolStarted/ToolFinished 整体覆盖，
    /// 随正文/思考增量一并组合渲染；最终态不保留）。
    pub(super) status_line: Option<String>,
}

impl StreamState {
    /// 组合当前流式文本（thinking 显示版 + 正文 + 状态行），整体按卡片
    /// 限额截断。正文增量与工具状态行刷新共用，保证两条路径渲染一致。
    pub(super) fn composed_text(&self) -> String {
        truncate_utf8(
            &compose_card_text(
                &thinking_display(&self.thinking),
                &self.answer,
                self.status_line.as_deref(),
            ),
            STREAM_CARD_MAX_TEXT,
        )
    }
}

/// 按字节上限切分文本为多块：优先完整行边界，单行超限时按字节硬切
/// （复用 [`truncate_utf8`] 的 UTF-8 边界语义）；至少返回一块（空文本
/// 返回单个空块）。
///
/// 用于最终回复的分块出口：卡片内容首块受平台卡片限额约束
/// （[`super::STREAM_CARD_MAX_TEXT`]），溢出部分作为后续文本消息逐块
/// 直发，保证最终回复完整送达（限额内分块 + 溢出直发）。
pub(super) fn split_utf8_chunks(s: &str, max_bytes: usize) -> Vec<String> {
    let mut chunks: Vec<String> = Vec::new();
    let mut cur = String::new();
    for line in s.split_inclusive('\n') {
        if cur.len() + line.len() <= max_bytes {
            cur.push_str(line);
            continue;
        }
        if !cur.is_empty() {
            chunks.push(std::mem::take(&mut cur));
        }
        if line.len() > max_bytes {
            // 单行超限：按字节硬切为多块（不劈开 UTF-8 字符）。
            let mut rest = line;
            while rest.len() > max_bytes {
                let head = truncate_utf8(rest, max_bytes);
                chunks.push(head.clone());
                rest = &rest[head.len()..];
            }
            cur.push_str(rest);
        } else {
            cur.push_str(line);
        }
    }
    if !cur.is_empty() || chunks.is_empty() {
        chunks.push(cur);
    }
    chunks
}

#[cfg(test)]
#[path = "feishu_thinking_tests.rs"]
mod tests;
