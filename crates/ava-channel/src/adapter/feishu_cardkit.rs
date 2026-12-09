//! 飞书 CardKit 流式卡片实体：幂等增量的流式渲染端点封装。
//!
//! 端点契约：
//! - `POST {base}/cards`：以 card JSON（schema 2.0）建卡片实体，含
//!   `streaming_mode: true` 与折叠摘要 `[Generating...]`；
//! - `PUT {base}/cards/{id}/elements/{element_id}/content`：只更新正文
//!   markdown 元素，携带递增 `sequence` + 每次唯一的 `uuid`（幂等）；
//! - `PATCH {base}/cards/{id}/settings`：关闭 `streaming_mode` 并写最终
//!   summary（按字符截断 50）；
//! - `DELETE {base}/cards/{id}`：删除实体（仅「建实体成功但引用消息发送
//!   失败」的降级回收场景，调用方 best-effort）。
//!
//! 结构：卡片 JSON / 请求体构造与 [`CardKitIds`] 供给器为纯函数（直接单测）；
//! HTTP 封装复用 [`super::FeishuAdapter`] 的 token 基建（feishu.rs 调用方
//! 取 token 后传入，与 feishu_typing 同款，不放开其私有方法可见性）。

use serde_json::{json, Value};

use super::ChannelError;

/// CardKit 端点前缀。
const CARDS_BASE_URL: &str = "https://open.feishu.cn/open-apis/cardkit/v1";

/// 流式进行中的折叠摘要（会话列表折叠态可见）。
const GENERATING_SUMMARY: &str = "[Generating...]";

/// 最终 summary 字符数上限（设计约定按字符计，多字节安全）。
const SUMMARY_MAX_CHARS: usize = 50;

/// 正文 markdown 元素 id（建卡与 PUT elements 端点共用）。
const CONTENT_ELEMENT_ID: &str = "content";

/// note 元素 id（建卡时空内容起步，收尾 PUT 写入耗时页脚）。
const NOTE_ELEMENT_ID: &str = "note";

/// 建卡片实体的请求 URL。
fn create_card_url() -> String {
    format!("{CARDS_BASE_URL}/cards")
}

/// 增量更新正文元素的请求 URL。
fn update_element_url(card_id: &str) -> String {
    format!("{CARDS_BASE_URL}/cards/{card_id}/elements/{CONTENT_ELEMENT_ID}/content")
}

/// 增量更新 note 元素的请求 URL。
fn update_note_url(card_id: &str) -> String {
    format!("{CARDS_BASE_URL}/cards/{card_id}/elements/{NOTE_ELEMENT_ID}/content")
}

/// 关闭流式（settings）的请求 URL。
fn card_settings_url(card_id: &str) -> String {
    format!("{CARDS_BASE_URL}/cards/{card_id}/settings")
}

/// 删除卡片实体的请求 URL。
fn delete_card_url(card_id: &str) -> String {
    format!("{CARDS_BASE_URL}/cards/{card_id}")
}

/// 构造 CardKit 卡片 JSON（schema 2.0）：流式开启 + 折叠摘要 +
/// 正文 markdown 元素（element_id 固定，PUT 增量端点据此定位）+
/// note 元素（空内容起步，收尾写入耗时页脚）。
///
/// `title` 为 Some 时顶层渲染 header（蓝色模板，CardKit 路径专属；
/// None 保持无 header 外观，与配置缺省行为一致）。
pub(super) fn build_cardkit_card_json(content: &str, title: Option<&str>) -> Value {
    let mut card = json!({
        "schema": "2.0",
        "config": {
            "streaming_mode": true,
            "summary": { "content": GENERATING_SUMMARY },
        },
        "body": {
            "elements": [
                { "tag": "markdown", "element_id": CONTENT_ELEMENT_ID, "content": content },
                {
                    "tag": "note",
                    "element_id": NOTE_ELEMENT_ID,
                    "elements": [ { "tag": "plain_text", "content": "" } ],
                },
            ],
        },
    });
    if let Some(t) = title {
        card["header"] = json!({
            "title": { "tag": "plain_text", "content": t },
            "template": "blue",
        });
    }
    card
}

/// 建实体请求 body：`data` 为卡片 JSON 字符串。
pub(super) fn build_create_body(card_json: &Value) -> Value {
    json!({ "type": "card_json", "data": card_json.to_string() })
}

/// 增量更新正文元素请求 body（幂等：递增 sequence + 每次唯一 uuid）。
pub(super) fn build_element_update_body(content: &str, sequence: u64, uuid: &str) -> Value {
    json!({ "content": content, "sequence": sequence, "uuid": uuid })
}

/// 关闭流式请求 body：`settings` 为设置 JSON 字符串（关流式 + 最终摘要）。
pub(super) fn build_settings_close_body(summary: &str, sequence: u64, uuid: &str) -> Value {
    let settings = json!({
        "streaming_mode": false,
        "summary": { "content": truncate_chars(summary, SUMMARY_MAX_CHARS) },
    });
    json!({ "settings": settings.to_string(), "sequence": sequence, "uuid": uuid })
}

/// note 元素更新请求 body（无 sequence/uuid）。
pub(super) fn build_note_update_body(content: &str) -> Value {
    json!({ "content": content })
}

/// 按字符数截断（summary 限额按字符计，多字节安全）。
fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    s.chars().take(max).collect()
}

/// 幂等供给器：为同一卡片实体的每次变更产出单调递增 `sequence` 与
/// 全局唯一 `uuid`（CardKit 以二者判定/去重变更）。
///
/// 每个流式卡片状态（feishu_thinking 的 `StreamState`）持有独立实例，
/// 保证同一卡片上 sequence 单调。
#[derive(Debug, Clone, Default)]
pub(super) struct CardKitIds {
    sequence: u64,
}

impl CardKitIds {
    /// 产出下一次变更的 `(sequence, uuid)`：sequence 从 1 递增。
    pub(super) fn next(&mut self) -> (u64, String) {
        self.sequence += 1;
        (self.sequence, uuid::Uuid::new_v4().to_string())
    }
}

/// 建卡片实体：`POST {base}/cards`，成功返回实体 `card_id`。
pub(super) async fn request_create_card(
    http: &reqwest::Client,
    token: &str,
    card_json: &Value,
) -> Result<String, ChannelError> {
    let resp = http
        .post(create_card_url())
        .header("Authorization", format!("Bearer {token}"))
        .json(&build_create_body(card_json))
        .send()
        .await
        .map_err(|e| ChannelError::Network(e.to_string()))?
        .json::<Value>()
        .await
        .map_err(|e| ChannelError::Platform(e.to_string()))?;
    if resp["code"] == 0 {
        Ok(resp["data"]["card_id"].as_str().unwrap_or("").to_string())
    } else {
        Err(ChannelError::Platform(format!(
            "create cardkit card failed: {}",
            resp["msg"].as_str().unwrap_or("unknown")
        )))
    }
}

/// 增量更新正文元素：`PUT {base}/cards/{card_id}/elements/{element_id}/content`。
pub(super) async fn request_update_element(
    http: &reqwest::Client,
    token: &str,
    card_id: &str,
    content: &str,
    sequence: u64,
    uuid: &str,
) -> Result<(), ChannelError> {
    let resp = http
        .put(update_element_url(card_id))
        .header("Authorization", format!("Bearer {token}"))
        .json(&build_element_update_body(content, sequence, uuid))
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
            "update cardkit element failed: {}",
            resp["msg"].as_str().unwrap_or("unknown")
        )))
    }
}

/// 关闭流式并写最终摘要：`PATCH {base}/cards/{card_id}/settings`。
pub(super) async fn request_close_settings(
    http: &reqwest::Client,
    token: &str,
    card_id: &str,
    summary: &str,
    sequence: u64,
    uuid: &str,
) -> Result<(), ChannelError> {
    let resp = http
        .patch(card_settings_url(card_id))
        .header("Authorization", format!("Bearer {token}"))
        .json(&build_settings_close_body(summary, sequence, uuid))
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
            "close cardkit card settings failed: {}",
            resp["msg"].as_str().unwrap_or("unknown")
        )))
    }
}

/// 更新 note 元素：`PUT {base}/cards/{card_id}/elements/{note}/content`
/// （收尾耗时页脚；调用方 best-effort，失败仅记日志）。
pub(super) async fn request_update_note(
    http: &reqwest::Client,
    token: &str,
    card_id: &str,
    content: &str,
) -> Result<(), ChannelError> {
    let resp = http
        .put(update_note_url(card_id))
        .header("Authorization", format!("Bearer {token}"))
        .json(&build_note_update_body(content))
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
            "update cardkit note failed: {}",
            resp["msg"].as_str().unwrap_or("unknown")
        )))
    }
}

/// 删除卡片实体：`DELETE {base}/cards/{card_id}`（降级回收，best-effort 调用）。
pub(super) async fn request_delete_card(
    http: &reqwest::Client,
    token: &str,
    card_id: &str,
) -> Result<(), ChannelError> {
    let resp = http
        .delete(delete_card_url(card_id))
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
            "delete cardkit card failed: {}",
            resp["msg"].as_str().unwrap_or("unknown")
        )))
    }
}

#[cfg(test)]
#[path = "feishu_cardkit_tests.rs"]
mod tests;
