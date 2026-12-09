//! 飞书 typing 表情回应（`Typing` emoji reaction）：入站消息即时反馈。
//!
//! 防御语义（简化版）：
//! - 同一 `target_id` 已有进行中回应 → add 跳过（重复加会触发用户推送）；
//! - add 失败 → 置 `disabled` 熔断，本回合内不再重试（clear 时复位）；
//!   不精确识别限流错误码，任何失败即熔断；
//! - remove 无状态 / `reaction_id` 为空 → 静默成功（幂等）。
//!
//! 不做「旧消息跳过」：ava 入站已有 dedup，重放场景不适用。
//!
//! 结构：[`TypingReactionRegistry`] 为纯状态机（同步、无 IO，直接单测）；
//! HTTP 封装 [`request_add_reaction`] / [`request_remove_reaction`] 复用
//! [`super::FeishuAdapter`] 的 tenant token 基建（由 feishu.rs 调用方取
//! token 后传入，避免放开其私有方法可见性）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::{json, Value};

use super::ChannelError;

/// 消息 reaction 端点前缀：`POST {base}` 挂回应，`DELETE {base}/{reaction_id}` 移除。
const REACTIONS_BASE_URL: &str = "https://open.feishu.cn/open-apis/im/v1/messages";

/// Typing 表情（飞书 emoji_type 标识）。
pub(super) const TYPING_EMOJI_TYPE: &str = "Typing";

/// 挂 Typing 回应的请求 URL。
fn add_reaction_url(message_id: &str) -> String {
    format!("{REACTIONS_BASE_URL}/{message_id}/reactions")
}

/// 移除 Typing 回应的请求 URL。
fn remove_reaction_url(message_id: &str, reaction_id: &str) -> String {
    format!("{REACTIONS_BASE_URL}/{message_id}/reactions/{reaction_id}")
}

/// 挂回应的请求 body（固定 Typing emoji）。
fn typing_reaction_body() -> Value {
    json!({ "reaction_type": { "emoji_type": TYPING_EMOJI_TYPE } })
}

/// 单个目标的 typing 回应状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TypingState {
    /// 回应挂在哪条入站消息上（reaction 删除端点需要）。
    pub(super) message_id: String,
    /// 平台返回的回应 id（删除端点路径参数；空 = 从未成功添加）。
    pub(super) reaction_id: String,
    /// 本回合熔断标记：add 失败后为 true，同目标后续 add 全部跳过。
    pub(super) disabled: bool,
}

/// [`TypingReactionRegistry::begin_add`] 的判定结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AddDecision {
    /// 已有状态（进行中或已熔断）：跳过本次 add。
    Skip,
    /// 无既有状态：已登记占位，允许发起 HTTP 请求。
    Proceed,
}

/// typing 回应状态机：`target_id → TypingState`。
///
/// 同步短临界区（不跨 await 持锁）；由 [`super::FeishuAdapter`] 持有，
/// `Arc` 共享使 `Clone` 出的适配器副本共用同一份状态（与其余字段语义一致），
/// 生命周期与适配器一致（回合结束 remove 即清条目）。
#[derive(Clone, Default)]
pub(super) struct TypingReactionRegistry {
    states: Arc<Mutex<HashMap<String, TypingState>>>,
}

impl TypingReactionRegistry {
    pub(super) fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, TypingState>> {
        self.states.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// add 前判定：无既有状态时登记占位（含 message_id）并放行，
    /// 已有状态（重复 add 或已熔断）时跳过。
    pub(super) fn begin_add(&self, target_id: &str, message_id: &str) -> AddDecision {
        let mut states = self.lock();
        if states.contains_key(target_id) {
            return AddDecision::Skip;
        }
        states.insert(
            target_id.to_string(),
            TypingState {
                message_id: message_id.to_string(),
                reaction_id: String::new(),
                disabled: false,
            },
        );
        AddDecision::Proceed
    }

    /// add 成功：写入平台返回的 reaction_id（占位条目已存在；被并发 take 则无操作）。
    pub(super) fn complete_add(&self, target_id: &str, reaction_id: &str) {
        if let Some(state) = self.lock().get_mut(target_id) {
            state.reaction_id = reaction_id.to_string();
        }
    }

    /// add 失败：熔断本回合（同目标后续 add 跳过；remove 时随条目清空复位）。
    pub(super) fn mark_disabled(&self, target_id: &str) {
        if let Some(state) = self.lock().get_mut(target_id) {
            state.disabled = true;
        }
    }

    /// remove：取走并清掉该目标状态（幂等源）。调用方仅在 `reaction_id`
    /// 非空时需要发删除请求；无状态时静默。
    pub(super) fn take(&self, target_id: &str) -> Option<TypingState> {
        self.lock().remove(target_id)
    }
}

/// 挂 Typing 回应：`POST /im/v1/messages/{message_id}/reactions`，
/// 成功返回平台 `data.reaction_id`。
pub(super) async fn request_add_reaction(
    http: &reqwest::Client,
    token: &str,
    message_id: &str,
) -> Result<String, ChannelError> {
    let resp = http
        .post(add_reaction_url(message_id))
        .header("Authorization", format!("Bearer {token}"))
        .json(&typing_reaction_body())
        .send()
        .await
        .map_err(|e| ChannelError::Network(e.to_string()))?
        .json::<Value>()
        .await
        .map_err(|e| ChannelError::Platform(e.to_string()))?;
    if resp["code"] == 0 {
        Ok(resp["data"]["reaction_id"].as_str().unwrap_or("").to_string())
    } else {
        Err(ChannelError::Platform(format!(
            "add typing reaction failed: {}",
            resp["msg"].as_str().unwrap_or("unknown")
        )))
    }
}

/// 移除 Typing 回应：`DELETE /im/v1/messages/{message_id}/reactions/{reaction_id}`。
pub(super) async fn request_remove_reaction(
    http: &reqwest::Client,
    token: &str,
    message_id: &str,
    reaction_id: &str,
) -> Result<(), ChannelError> {
    let resp = http
        .delete(remove_reaction_url(message_id, reaction_id))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .map_err(|e| ChannelError::Network(e.to_string()))?
        .json::<Value>()
        .await
        .map_err(|e| ChannelError::Platform(e.to_string()))?;
    if resp["code"] == 0 {
        Ok(())
    } else {
        Err(ChannelError::Platform(format!(
            "remove typing reaction failed: {}",
            resp["msg"].as_str().unwrap_or("unknown")
        )))
    }
}

#[cfg(test)]
#[path = "feishu_typing_tests.rs"]
mod tests;
