//! 钉钉首响表情：入站消息到达即贴内置「🤔思考中」文本表情，回合 settle
//! 时撤回，给用户即时的「已收到」反馈。add 为 fire-and-forget（失败不阻塞出站主流程），
//! recall awaited（防表情残留）；两类失败一律仅记日志，绝不影响消息链路。

use std::time::Duration;

use serde_json::{json, Value};

use super::ChannelError;

const EMOTION_REPLY_URL: &str = "https://api.dingtalk.com/v1.0/robot/emotion/reply";
const EMOTION_RECALL_URL: &str = "https://api.dingtalk.com/v1.0/robot/emotion/recall";
/// 单次表情请求超时（5s）。
const EMOTION_TIMEOUT: Duration = Duration::from_secs(5);

/// 表情请求体（emotionType=2 + 内置「🤔思考中」文本表情，
/// emotionId/backgroundId 为钉钉表情平台内置资源）。
fn build_emotion_body(robot_code: &str, open_msg_id: &str, open_conversation_id: &str) -> Value {
    json!({
        "robotCode": robot_code,
        "openMsgId": open_msg_id,
        "openConversationId": open_conversation_id,
        "emotionType": 2,
        "emotionName": "🤔思考中",
        "textEmotion": {
            "emotionId": "2659900",
            "emotionName": "🤔思考中",
            "text": "🤔思考中",
            "backgroundId": "im_bg_1",
        },
    })
}

/// 表情 POST 原语（reply / recall 共用；非 2xx 报平台错误，截断 body 防
/// 日志膨胀）。`.json()` 自带 `Content-Type: application/json`。
async fn post_emotion(
    http: &reqwest::Client,
    token: &str,
    url: &str,
    path: &'static str,
    robot_code: &str,
    open_msg_id: &str,
    open_conversation_id: &str,
) -> Result<(), ChannelError> {
    let resp = http
        .post(url)
        .header("x-acs-dingtalk-access-token", token)
        .json(&build_emotion_body(robot_code, open_msg_id, open_conversation_id))
        .timeout(EMOTION_TIMEOUT)
        .send()
        .await
        .map_err(|e| ChannelError::Network(format!("emotion {path}: {e}")))?;
    if resp.status().is_success() {
        return Ok(());
    }
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    Err(ChannelError::Platform(format!(
        "emotion {path} failed {status}: {}",
        body.chars().take(200).collect::<String>()
    )))
}

/// 贴「🤔思考中」表情（reply）。空 msgId / conversationId 直接跳过
/// （无主消息的表情请求只会报错）。
pub(super) async fn emotion_reply(
    http: &reqwest::Client,
    token: &str,
    robot_code: &str,
    open_msg_id: &str,
    open_conversation_id: &str,
) -> Result<(), ChannelError> {
    if open_msg_id.is_empty() || open_conversation_id.is_empty() {
        return Ok(());
    }
    post_emotion(
        http,
        token,
        EMOTION_REPLY_URL,
        "reply",
        robot_code,
        open_msg_id,
        open_conversation_id,
    )
    .await
}

/// 撤回表情（recall）。空参数跳过；调用方吞错误仅记日志。
pub(super) async fn emotion_recall(
    http: &reqwest::Client,
    token: &str,
    robot_code: &str,
    open_msg_id: &str,
    open_conversation_id: &str,
) -> Result<(), ChannelError> {
    if open_msg_id.is_empty() || open_conversation_id.is_empty() {
        return Ok(());
    }
    post_emotion(
        http,
        token,
        EMOTION_RECALL_URL,
        "recall",
        robot_code,
        open_msg_id,
        open_conversation_id,
    )
    .await
}

#[cfg(test)]
#[path = "dingtalk_emotion_tests.rs"]
mod tests;
