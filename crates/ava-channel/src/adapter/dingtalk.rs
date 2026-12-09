//! 钉钉适配器：基于钉钉 Stream 长连接（WebSocket）模式。
//!
//! 协议要点：
//! - 注册：`POST https://api.dingtalk.com/v1.0/gateway/connections/open`，携带
//!   clientId/clientSecret/订阅（`/v1.0/im/bot/messages/get`、`/v1.0/card/instances/callback`、`*`），
//!   返回 `endpoint + ticket`；
//! - 入站：连接 `{endpoint}?ticket={ticket}`，收到 `CALLBACK`/`EVENT` 帧后回 `AckMessage`（code 200）；
//! - 出站：OAuth token（v1.0）后按 `cid` 前缀区分群聊/单聊发送文本、互动卡片；
//! - 媒体：`/v1.0/robot/messageFiles/download` 下载、`/oapi.dingtalk.com/media/upload` 上传。
//!
//! 能力矩阵见 [`crate::model::ChannelCapabilities::dingtalk`]。

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::Mutex;
use uuid::Uuid;

use super::dingtalk_cardkit::{
    build_create_body, build_deliver_body, build_instances_body, build_stream_frame_body,
    card_call, gen_guid, gen_out_track_id, render_live, AiCardState, CardCapability, CardMethod,
    DeliverScope, DEFAULT_CONTENT_KEY, CARD_DELIVER_URL, CARD_INSTANCES_URL, CARD_STREAMING_URL,
    FLOW_FINISHED, FLOW_INPUTING, OFFICIAL_AI_CARD_CONTENT_KEY, OFFICIAL_AI_CARD_TEMPLATE_ID,
};
use super::dingtalk_emotion::{emotion_recall, emotion_reply};
use super::{
    ChannelAdapter, ChannelCapabilities, ChannelError, DingTalkConfig, DingTalkReplyMode,
    SharedChannelEventTx,
};
use crate::model::ChannelKind;

const TOKEN_URL: &str = "https://api.dingtalk.com/v1.0/oauth2/accessToken";
const GROUP_SEND_URL: &str = "https://api.dingtalk.com/v1.0/robot/groupMessages/send";
const OTO_SEND_URL: &str = "https://api.dingtalk.com/v1.0/robot/oToMessages/batchSend";
const CARD_SEND_URL: &str = "https://api.dingtalk.com/v1.0/im/v1.0/robot/interactiveCards/send";
const CARD_UPDATE_URL: &str = "https://api.dingtalk.com/v1.0/im/robots/interactiveCards";
const MEDIA_UPLOAD_URL: &str = "https://oapi.dingtalk.com/media/upload";
const MEDIA_DOWNLOAD_URL: &str = "https://api.dingtalk.com/v1.0/robot/messageFiles/download";
/// 入站媒体大小上限（官方未公布上限，自限 25MB 防御）。
const MEDIA_DOWNLOAD_MAX_BYTES: usize = 25 * 1024 * 1024;
const TOKEN_CACHE_SECS: u64 = 7000;

/// 空回复占位（输出额度被推理占满的用户提示）。
const EMPTY_MODEL_RESPONSE: &str =
    "⚠️ **模型本次未产出正文**\n> 可能是输出额度被推理占满，请调大 `max_tokens` 或更换模型后重试。";

/// 钉钉 Stream 适配器。
#[derive(Clone)]
pub struct DingTalkAdapter {
    config: DingTalkConfig,
    token: Arc<Mutex<Option<(String, Instant)>>>,
    http: reqwest::Client,
    event_tx: SharedChannelEventTx,
    shutdown_tx: Arc<Mutex<Option<broadcast::Sender<()>>>>,
    /// 进行中的 AI 卡片流式状态：target_id → state（renderLive 模型，
    /// 工具行并入正文流）。
    ai_cards: Arc<Mutex<HashMap<String, AiCardState>>>,
    /// AI 卡片能力熔断（进程级）：403/权限类失败
    /// 置位后所有卡片动作跳过，回复全部转 markdown 直发。
    card_capability: Arc<std::sync::Mutex<CardCapability>>,
    /// 活跃首响表情：target_id → 入站 openMsgId。
    /// remove 钩子签名只有 target_id，msgId 由 add 时记录；同目标已有
    /// 活跃表情时跳过（重复贴会触发用户推送）。
    active_emotions: Arc<Mutex<HashMap<String, String>>>,
    /// 会话目标 → 出站目标信息（入站消息回调学习）。
    /// 发送 API 的 `robotCode` 必须与消息回调来源一致——扫码一键创建的
    /// 智能体应用其机器人 code 不保证等于 appKey（clientId），缺失时回退。
    /// 会话形态同样入站学习：钉钉单聊 conversationId 与群聊同以 `cid`
    /// 开头，前缀不可辨型，误判会走错发送 API（单聊走群 API 报
    /// `resource.not.found: robot 不存在`）。
    robot_codes: Arc<Mutex<HashMap<String, DingTalkTarget>>>,
}

/// 出站目标信息：入站消息回调学习的发送参数快照。
#[derive(Debug, Clone, PartialEq)]
pub(super) struct DingTalkTarget {
    /// 机器人 code：入站 `data.robotCode`，发送 API 必填。
    robot_code: String,
    /// 会话形态：入站 `data.conversationType`（`1` 单聊 / `2` 群聊）。
    conversation_type: Option<String>,
    /// 发送者 staffId：入站 `data.senderStaffId`，单聊发送 `userIds` 用。
    sender_staff_id: Option<String>,
    /// 入站消息携带的回复 webhook（文本回复主通道）：POST 即达，不依赖
    /// robot 消息推送 API，天然绑定消息来源
    /// 机器人与会话。会话级时效通道，过期后回退 robot 消息 API。
    session_webhook: Option<String>,
    /// webhook 失效时间（ms epoch，入站 `data.sessionWebhookExpiredTime`，
    /// 官方约 1 小时时效）。
    webhook_expired_ms: Option<i64>,
    /// 学习时刻：无显式失效时间时的兜底锚点（学习后 55min 内视为有效）。
    learned_at: Instant,
}

impl Default for DingTalkTarget {
    /// 学习时刻默认为当下（`Instant` 无 `Default`；「刚学习」语义使无显式
    /// 失效时间的 webhook 在默认构造下按兜底 TTL 有效）。
    fn default() -> Self {
        Self {
            robot_code: String::new(),
            conversation_type: None,
            sender_staff_id: None,
            session_webhook: None,
            webhook_expired_ms: None,
            learned_at: Instant::now(),
        }
    }
}

/// webhook 无显式失效时间时的兜底有效期（官方约 1 小时，留 5min 余量）。
const WEBHOOK_FALLBACK_TTL: Duration = Duration::from_secs(55 * 60);

impl DingTalkTarget {
    /// 会话形态判定：优先学习记录，缺失回退 `cid` 前缀猜测（主动推送 /
    /// 重启后无学习记录的兜底，仅群聊可靠——单聊 cid 同样命中前缀）。
    fn is_group(target_id: &str, learned: Option<&DingTalkTarget>) -> bool {
        match learned.and_then(|t| t.conversation_type.as_deref()) {
            Some("2") => true,
            Some("1") => false,
            _ => target_id.starts_with("cid"),
        }
    }

    /// 未过期的回复 webhook：优先入站显式失效时间，缺失时按学习时刻兜底。
    fn active_session_webhook(&self) -> Option<&str> {
        let webhook = self.session_webhook.as_deref().filter(|s| !s.is_empty())?;
        let valid = match self.webhook_expired_ms {
            Some(ms) => ms > system_now_ms(),
            None => self.learned_at.elapsed() < WEBHOOK_FALLBACK_TTL,
        };
        valid.then_some(webhook)
    }
}

/// 当前 Unix 毫秒（webhook 失效时间比较用）。
pub(super) fn system_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

impl DingTalkAdapter {
    pub fn new(config: DingTalkConfig) -> Self {
        Self {
            config,
            token: Arc::new(Mutex::new(None)),
            http: reqwest::Client::new(),
            event_tx: Arc::new(std::sync::Mutex::new(None)),
            shutdown_tx: Arc::new(Mutex::new(None)),
            ai_cards: Arc::new(Mutex::new(HashMap::new())),
            card_capability: Arc::new(std::sync::Mutex::new(CardCapability::default())),
            active_emotions: Arc::new(Mutex::new(HashMap::new())),
            robot_codes: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 出站目标信息：优先回用该目标入站消息学习到的快照（键为
    /// conversationId 或 senderStaffId，由 WS 入站写入），缺失回退默认
    /// （robotCode=clientId，会话形态未知）。
    async fn target_info_for(&self, target_id: &str) -> DingTalkTarget {
        self.robot_codes
            .lock()
            .await
            .get(target_id)
            .cloned()
            .unwrap_or_else(|| DingTalkTarget {
                robot_code: self.config.client_id.clone(),
                ..DingTalkTarget::default()
            })
    }

    /// 文本回复的 webhook 主通道：目标有未过期的入站
    /// sessionWebhook 且 msgKey 支持映射时，POST webhook 直达。返回
    /// `None` 表示不适用（回退 robot 消息 API）；`Some(Err)` 表示 webhook
    /// 发送失败（同样回退 robot API，不中断回复）。
    async fn send_via_session_webhook(
        &self,
        target_id: &str,
        msg_key: &str,
        msg_param: &Value,
    ) -> Option<Result<String, ChannelError>> {
        let webhook = self
            .target_info_for(target_id)
            .await
            .active_session_webhook()
            .map(str::to_string)?;
        let body = session_webhook_body(msg_key, msg_param)?;
        let resp = match self.http.post(&webhook).json(&body).send().await {
            Ok(resp) => resp,
            Err(e) => {
                return Some(Err(ChannelError::Network(e.to_string())));
            }
        };
        if resp.status().is_success() {
            Some(Ok(String::new()))
        } else {
            Some(Err(ChannelError::Platform(format!(
                "sessionWebhook send failed: {}",
                resp.status()
            ))))
        }
    }

    /// 获取 OAuth token（缓存 ~7000s，与 WS 监听循环共享缓存）。
    async fn get_token(&self) -> Result<String, ChannelError> {
        ensure_token(
            &self.http,
            &self.config.client_id,
            self.config.client_secret.as_deref().unwrap_or(""),
            &self.token,
        )
        .await
    }

    async fn send_message(
        &self,
        target_id: &str,
        msg_key: &str,
        msg_param: Value,
    ) -> Result<String, ChannelError> {
        let token = self.get_token().await?;
        // 文本/markdown 优先回用入站 sessionWebhook（回复主通道：不依赖
        // robot 消息推送 API，天然绑定消息来源机器人与会话）；webhook 不可用
        // （未学习/已过期/msgKey 不
        // 支持）或发送失败时回退 robot 消息 API（按学习型别路由）。
        match self
            .send_via_session_webhook(target_id, msg_key, &msg_param)
            .await
        {
            Some(Ok(receipt)) => return Ok(receipt),
            // webhook 发送失败必须回退 robot 消息 API（此前的早退使整条
            // 发送直接终止，最终回复丢失）。
            Some(Err(e)) => {
                tracing::warn!(%e, %target_id, "dingtalk sessionWebhook send failed, fallback to robot api");
            }
            None => {}
        }
        let info = self.target_info_for(target_id).await;
        // 会话形态：优先入站学习记录。钉钉单聊 conversationId 同以 `cid`
        // 开头，仅按前缀判型会把单聊误路由到群聊 API（报 robot 不存在）。
        let is_group = DingTalkTarget::is_group(target_id, Some(&info));
        let (url, body) = if is_group {
            (
                GROUP_SEND_URL,
                json!({
                    "robotCode": info.robot_code,
                    "openConversationId": target_id,
                    "msgKey": msg_key,
                    "msgParam": msg_param.to_string(),
                }),
            )
        } else {
            // 单聊：`userIds` 须为 staffId，conversationId 不可用。
            let user = info
                .sender_staff_id
                .clone()
                .unwrap_or_else(|| target_id.to_string());
            (
                OTO_SEND_URL,
                json!({
                    "robotCode": info.robot_code,
                    "userIds": vec![user],
                    "msgKey": msg_key,
                    "msgParam": msg_param.to_string(),
                }),
            )
        };
        let resp = self
            .http
            .post(url)
            .header("x-acs-dingtalk-access-token", token)
            .json(&body)
            .send()
            .await
            .map_err(|e| ChannelError::Network(e.to_string()))?
            .json::<Value>()
            .await
            .map_err(|e| ChannelError::Platform(e.to_string()))?;
        let process_key = resp["processQueryKey"].as_str().unwrap_or("").to_string();
        let is_ok = !process_key.is_empty()
            || resp.get("code").map(|c| c.as_str() == Some("200")).unwrap_or(false);
        if is_ok {
            Ok(process_key)
        } else {
            Err(ChannelError::Platform(format!(
                "send message failed: {resp}"
            )))
        }
    }

    /// 发送互动卡片（单聊/群聊），返回 cardBizId。
    async fn send_interactive_card(
        &self,
        conversation_id: &str,
        conversation_type: &str,
        sender_staff_id: Option<&str>,
        card_data: Value,
    ) -> Result<String, ChannelError> {
        let token = self.get_token().await?;
        // robotCode 键与会话形态对齐：群聊查 conversationId，单聊查 senderStaffId。
        let robot_code_key = if conversation_type == "2" {
            conversation_id
        } else {
            sender_staff_id.unwrap_or(conversation_id)
        };
        let robot_code = self.target_info_for(robot_code_key).await.robot_code;
        let biz_id = {
            let mut hasher = Sha256::new();
            let factor = format!(
                "{}_{}_{}_{}",
                sender_staff_id.unwrap_or(""),
                conversation_id,
                Uuid::new_v4(),
                Uuid::new_v4()
            );
            hasher.update(factor.as_bytes());
            format!("{:x}", hasher.finalize())
        };
        let mut body = json!({
            "cardTemplateId": "589420e2-c1e2-46ef-a5ed-b8728e654da9.schema",
            "robotCode": robot_code,
            "cardData": card_data.to_string(),
            "cardBizId": biz_id,
        });
        if conversation_type == "2" {
            body["openConversationId"] = json!(conversation_id);
        } else {
            let staff_id = sender_staff_id.ok_or_else(|| {
                ChannelError::Config("私聊消息缺少 sender_staff_id".to_string())
            })?;
            body["singleChatReceiver"] = json!(json!({ "userId": staff_id }).to_string());
        }
        let resp = self
            .http
            .post(CARD_SEND_URL)
            .header("x-acs-dingtalk-access-token", token)
            .json(&body)
            .send()
            .await
            .map_err(|e| ChannelError::Network(e.to_string()))?
            .json::<Value>()
            .await
            .map_err(|e| ChannelError::Platform(e.to_string()))?;
        if resp.get("processQueryKey").is_some() || resp.get("cardBizId").is_some() {
            Ok(biz_id)
        } else {
            Err(ChannelError::Platform(format!(
                "send interactive card failed: {resp}"
            )))
        }
    }

    /// AI 卡片正文变量名：显式配置优先；未配置时官方模板用其自有变量名
    /// `msgContent`，自建模板用 `content`。
    fn ai_card_content_key(&self) -> &str {
        if let Some(key) = self
            .config
            .ai_card_content_key
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            return key;
        }
        if self.ai_card_template() == OFFICIAL_AI_CARD_TEMPLATE_ID {
            OFFICIAL_AI_CARD_CONTENT_KEY
        } else {
            DEFAULT_CONTENT_KEY
        }
    }

    /// AI 卡片模板 ID（空串视为未配置 = 回退官方 AI 卡片模板，开箱即用）。
    fn ai_card_template(&self) -> &str {
        self.config
            .ai_card_template_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(OFFICIAL_AI_CARD_TEMPLATE_ID)
    }

    /// 目标回复载体：按会话形态取分列配置（默认 AI 卡片）。
    async fn reply_mode_for(&self, target_id: &str) -> DingTalkReplyMode {
        let info = self.target_info_for(target_id).await;
        if DingTalkTarget::is_group(target_id, Some(&info)) {
            self.config.reply_mode_group
        } else {
            self.config.reply_mode_direct
        }
    }

    /// 卡片能力熔断当前是否可用。
    fn capability_available(&self) -> bool {
        self.card_capability
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .available()
    }

    /// 登记活跃首响表情：同目标已有进行中的回应时跳过（重复贴会触发用户
    /// 推送，trait 契约），返回是否登记成功。
    async fn register_emotion(&self, target_id: &str, message_id: &str) -> bool {
        let mut emotions = self.active_emotions.lock().await;
        if emotions.contains_key(target_id) {
            return false;
        }
        emotions.insert(target_id.to_string(), message_id.to_string());
        true
    }

    /// 取走活跃首响表情的 openMsgId（recall 消费；取走即不再重复撤回）。
    async fn take_emotion(&self, target_id: &str) -> Option<String> {
        self.active_emotions.lock().await.remove(target_id)
    }

    /// 记录一次卡片失败；命中永久性能力缺失（403/权限）时打开进程级熔断
    /// 并返回 true。
    fn record_capability_failure(&self, err: &ChannelError) -> bool {
        let mut cap = self
            .card_capability
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cap.record_failure(&err.to_string()) {
            tracing::warn!(
                reason = cap.reason().unwrap_or(""),
                "dingtalk AI card capability unavailable, replies fall back to markdown"
            );
            return true;
        }
        false
    }

    /// 建卡并投放（create 与 deliver 分离两个端点，
    /// 均不带正文），成功返回 outTrackId。
    async fn card_create_and_deliver(&self, target_id: &str) -> Result<String, ChannelError> {
        let token = self.get_token().await?;
        let out_track_id = gen_out_track_id();
        let info = self.target_info_for(target_id).await;
        // 投放范围：优先入站学习型别（单聊 cid 同样以 `cid` 开头，前缀不可
        // 辨型）；单聊 openSpaceId 须为 `IM_ROBOT.{staffId}`，conversationId
        // 不可用。无学习记录回退前缀猜测。
        let scope = match info.conversation_type.as_deref() {
            Some("1") => DeliverScope::Robot,
            Some("2") => DeliverScope::Group,
            _ => DeliverScope::from_target(target_id),
        };
        let scope_target = if scope == DeliverScope::Robot {
            info.sender_staff_id
                .clone()
                .unwrap_or_else(|| target_id.to_string())
        } else {
            target_id.to_string()
        };
        card_call(
            &self.http,
            &token,
            CardMethod::Post,
            CARD_INSTANCES_URL,
            &build_create_body(&out_track_id, self.ai_card_template()),
        )
        .await?;
        card_call(
            &self.http,
            &token,
            CardMethod::Post,
            CARD_DELIVER_URL,
            &build_deliver_body(&out_track_id, scope, &info.robot_code, &scope_target),
        )
        .await?;
        Ok(out_track_id)
    }

    /// 卡片实例状态更新（PUT instances：INPUTING 前置 / FINISHED 收尾）。
    async fn card_instances_put(
        &self,
        out_track_id: &str,
        flow_status: &str,
        content: &str,
        finalize: bool,
    ) -> Result<(), ChannelError> {
        let token = self.get_token().await?;
        let body = build_instances_body(
            out_track_id,
            flow_status,
            content,
            finalize,
            self.ai_card_content_key(),
        );
        card_call(
            &self.http,
            &token,
            CardMethod::Put,
            CARD_INSTANCES_URL,
            &body,
        )
        .await
    }

    /// 流式全量帧（PUT streaming，isFull=true；非末帧裁尾换行防 `<br>` 闪烁）。
    async fn card_stream_frame(
        &self,
        out_track_id: &str,
        content: &str,
        finished: bool,
    ) -> Result<(), ChannelError> {
        let token = self.get_token().await?;
        let body = build_stream_frame_body(
            out_track_id,
            &gen_guid(),
            content,
            finished,
            self.ai_card_content_key(),
        );
        card_call(
            &self.http,
            &token,
            CardMethod::Put,
            CARD_STREAMING_URL,
            &body,
        )
        .await
    }

    /// 流式写入（stream）：首个流式帧前置 PUT instances 置「输入中」。
    async fn card_stream(
        &self,
        state: &mut AiCardState,
        content: &str,
        finished: bool,
    ) -> Result<(), ChannelError> {
        if !state.inputing_started {
            self.card_instances_put(&state.out_track_id, FLOW_INPUTING, content, false)
                .await?;
            state.inputing_started = true;
        }
        self.card_stream_frame(&state.out_track_id, content, finished)
            .await
    }

    /// 卡片收尾（finish）：finalize 帧 + FINISHED instances
    ///（cardUpdateOptions.updateCardDataByKey）。
    async fn card_finish(
        &self,
        state: &mut AiCardState,
        content: &str,
    ) -> Result<(), ChannelError> {
        self.card_stream(state, content, true).await?;
        self.card_instances_put(&state.out_track_id, FLOW_FINISHED, content, true)
            .await
    }

    /// 流式增量入口（renderLive 模型，chunk 增量并入视图）：
    /// markdown/text 载体 no-op（最终回复经 `send_end` 直发）；AI 卡片
    /// 载体增量并入 live 视图并按节流刷新全量帧。
    async fn stream_delta(&self, target_id: &str, text: &str) -> Result<(), ChannelError> {
        if self.reply_mode_for(target_id).await != DingTalkReplyMode::Aicard {
            return Ok(());
        }
        if !self.capability_available() {
            // 进程级熔断已打开：增量静默丢弃，最终回复经 `send_end` 降级直发。
            return Ok(());
        }
        let has_active_state = {
            let states = self.ai_cards.lock().await;
            match states.get(target_id) {
                Some(s) if s.downgraded => return Ok(()),
                Some(_) => true,
                None => false,
            }
        };
        if has_active_state {
            if let Some(s) = self.ai_cards.lock().await.get_mut(target_id) {
                s.append_text(text);
            }
            self.flush_live(target_id, false).await;
            return Ok(());
        }
        // 纯空白增量不建卡：等真实内容到达再投放，避免先行投出空白卡片。
        if text.trim().is_empty() {
            return Ok(());
        }
        match self.card_create_and_deliver(target_id).await {
            Ok(out_track_id) => {
                let mut state = AiCardState::new(out_track_id);
                state.append_text(text);
                self.ai_cards
                    .lock()
                    .await
                    .insert(target_id.to_string(), state);
                // 首帧立即上屏（卡片回合开始即投放，首个 flush 无建卡延迟）。
                self.flush_live(target_id, true).await;
            }
            Err(e) => {
                tracing::warn!(%e, %target_id, "dingtalk AI card create failed, turn falls back to markdown");
                self.record_capability_failure(&e);
                // 占位状态标记本回合卡片不可用：后续增量 no-op，最终回复直发。
                self.ai_cards
                    .lock()
                    .await
                    .insert(target_id.to_string(), AiCardState::degraded());
            }
        }
        Ok(())
    }

    /// 渲染并刷新 live 视图：renderLive 后以
    /// isFull 全量帧上屏；超长（maxCardChars）滚动新卡接续余段。`force`
    /// 绕过节流（首帧/工具行即时上屏）。
    async fn flush_live(&self, target_id: &str, force: bool) {
        if !self.config.streaming_enabled || !self.capability_available() {
            return;
        }
        let throttle = Duration::from_millis(self.config.stream_throttle_ms);
        let (content, last_flushed, needs_rollover, full_chars) = {
            let mut states = self.ai_cards.lock().await;
            let Some(s) = states.get_mut(target_id) else {
                return;
            };
            if s.downgraded {
                return;
            }
            if !force && s.last_flush.elapsed() < throttle {
                return;
            }
            s.last_flush = Instant::now();
            let content = s.content_after_carry();
            let full_chars = s.carry_offset + content.chars().count();
            (content, s.last_flushed.clone(), s.needs_rollover, full_chars)
        };
        if content.trim().is_empty() {
            return;
        }
        let needs_rollover = needs_rollover || content.chars().count() > self.config.max_card_chars;
        if needs_rollover {
            // 超长滚动（rollover）：旧卡结算指针文案，新卡从全量偏移续写。
            let head = if content.trim().is_empty() {
                if last_flushed.is_empty() {
                    "…".to_string()
                } else {
                    last_flushed
                }
            } else {
                content.clone()
            };
            let settle = format!("{head}\n\n> ⤵️ 输出继续，见下方新卡片");
            let Some(mut state) = self.ai_cards.lock().await.remove(target_id) else {
                return;
            };
            // 旧卡结算失败仅记日志：不因 finish 失败中断接续。
            if let Err(e) = self.card_finish(&mut state, &settle).await {
                tracing::warn!(%e, %target_id, "dingtalk AI card rollover finish failed");
                self.record_capability_failure(&e);
            }
            match self.card_create_and_deliver(target_id).await {
                Ok(new_id) => {
                    state.out_track_id = new_id;
                    state.carry_offset = full_chars;
                    state.last_flushed.clear();
                    state.needs_rollover = false;
                    state.inputing_started = false;
                }
                Err(e) => {
                    tracing::warn!(%e, %target_id, "dingtalk AI card rollover create failed, turn falls back to markdown");
                    self.record_capability_failure(&e);
                    state.downgraded = true;
                }
            }
            self.ai_cards
                .lock()
                .await
                .insert(target_id.to_string(), state);
            return;
        }
        if content == last_flushed {
            return;
        }
        // 常规全量帧。失败仅记日志不降级（isFull 全量帧由下一增量自愈，
        // 仅熔断类错误置 downgraded）。
        let Some(mut state) = self.ai_cards.lock().await.remove(target_id) else {
            return;
        };
        match self.card_stream(&mut state, &content, false).await {
            Ok(()) => {
                state.last_flushed = content;
            }
            Err(e) => {
                tracing::warn!(%e, %target_id, "dingtalk AI card stream frame failed");
                if self.record_capability_failure(&e) {
                    state.downgraded = true;
                }
            }
        }
        self.ai_cards
            .lock()
            .await
            .insert(target_id.to_string(), state);
    }

    /// 思考流增量：no-op（G4：思考流不渲染，display-only 事件
    /// 在钉钉渠道直接丢弃，最终回复仅含净正文）。
    async fn stream_reasoning_delta(
        &self,
        _target_id: &str,
        _text: &str,
    ) -> Result<(), ChannelError> {
        Ok(())
    }

    /// 工具行并入 live 视图（tool 开始/完成两态）：开始
    /// `⚙️ {tool} 执行中…`，完成回落 `⚙️ {tool} ✓`，随下一帧并入正文流。
    /// 仅卡片路径活跃时消费（返回 true，分发器不再发独立文本）；无卡片 /
    /// 降级 / markdown 模式返回 false 维持独立文本反馈。
    async fn stream_tool_status(
        &self,
        target_id: &str,
        tool_name: &str,
        args: Option<&str>,
    ) -> bool {
        let active = {
            let states = self.ai_cards.lock().await;
            states
                .get(target_id)
                .map(|s| !s.downgraded)
                .unwrap_or(false)
        };
        if !active {
            return false;
        }
        {
            let mut states = self.ai_cards.lock().await;
            if let Some(s) = states.get_mut(target_id) {
                // args 有值 = 工具开始（工具行仅用工具名，参数摘要不入卡）；
                // None = 工具完成回落 ✓。
                if args.is_some() {
                    s.push_tool(tool_name);
                } else {
                    s.finish_tool(tool_name);
                }
            }
        }
        // 工具行即时上屏（强制刷新绕过节流，工具事件即时 flush）。
        self.flush_live(target_id, true).await;
        true
    }

    /// 流式结束 / 最终回复：快照删状态 →
    /// 最终文本 = 净正文 || live 渲染（roll-over 后为余段）|| 空占位 →
    /// 卡片 finish；卡片不可用或收尾失败降级 markdown/text 直发。
    async fn stream_card_finish(&self, target_id: &str, text: &str) -> Result<String, ChannelError> {
        let state = self.ai_cards.lock().await.remove(target_id);
        if let Some(mut state) = state {
            if !state.downgraded && self.capability_available() {
                // 最终文本：净正文优先；无正文时 live 渲染（roll-over 后为
                // 余段，余段空且有前序卡则给指针文案）；全空给空回复占位。
                let mut final_text = if text.trim().is_empty() {
                    String::new()
                } else {
                    text.to_string()
                };
                if final_text.trim().is_empty() {
                    if state.carry_offset > 0 {
                        final_text = state.content_after_carry();
                        if final_text.trim().is_empty()
                            && !render_live(&state.segments).trim().is_empty()
                        {
                            final_text = "（完整内容见上方卡片）".to_string();
                        }
                    } else {
                        final_text = render_live(&state.segments);
                    }
                }
                if final_text.trim().is_empty() {
                    final_text = EMPTY_MODEL_RESPONSE.to_string();
                }
                match self.card_finish(&mut state, &final_text).await {
                    Ok(()) => return Ok(state.out_track_id),
                    Err(e) => {
                        tracing::warn!(%e, %target_id, "dingtalk AI card finish failed, fallback to direct send");
                        self.record_capability_failure(&e);
                    }
                }
            }
        }
        // 无卡片（markdown/text 载体、降级、熔断、二次分块）或收尾失败：
        // markdown/text 直发（sessionWebhook 主通道，robot API 内建回退）。
        if self.reply_mode_for(target_id).await == DingTalkReplyMode::Text {
            self.send_text(target_id, text).await
        } else {
            self.send_message(
                target_id,
                "sampleMarkdown",
                json!({ "title": self.config.markdown_title, "text": text }),
            )
            .await
        }
    }

    async fn upload_media(&self, file_path: &str, media_type: &str) -> Result<String, ChannelError> {
        let path = std::path::Path::new(file_path);
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();
        let bytes = std::fs::read(file_path)
            .map_err(|e| ChannelError::Config(format!("read file failed: {e}")))?;
        self.upload_media_bytes(bytes, file_name, media_type).await
    }

    /// 上传字节内容为媒体，返回 media_id。`file` 类型 mime 用
    /// `application/octet-stream`，`image` 用 `image/jpeg`。
    async fn upload_media_bytes(
        &self,
        bytes: Vec<u8>,
        file_name: String,
        media_type: &str,
    ) -> Result<String, ChannelError> {
        let token = self.get_token().await?;
        let url = format!("{MEDIA_UPLOAD_URL}?access_token={token}&type={media_type}");
        let mime = if media_type == "image" {
            "image/jpeg"
        } else {
            "application/octet-stream"
        };
        let part = reqwest::multipart::Part::bytes(bytes)
            .file_name(file_name)
            .mime_str(mime)
            .map_err(|e| ChannelError::Platform(e.to_string()))?;
        let form = reqwest::multipart::Form::new().part("media", part);
        let resp = self
            .http
            .post(url)
            .multipart(form)
            .send()
            .await
            .map_err(|e| ChannelError::Network(e.to_string()))?
            .json::<Value>()
            .await
            .map_err(|e| ChannelError::Platform(e.to_string()))?;
        resp["media_id"]
            .as_str()
            .map(std::string::ToString::to_string)
            .ok_or_else(|| {
                ChannelError::Platform(format!(
                    "upload media failed: {} (code={})",
                    resp["errmsg"].as_str().unwrap_or("unknown"),
                    resp["errcode"]
                ))
            })
    }

}

pub(super) fn emit(tx: &SharedChannelEventTx, evt: (ChannelKind, Value)) {
    if let Ok(tx_lock) = tx.lock() {
        if let Some(tx) = tx_lock.as_ref() {
            let _ = tx.send(evt);
        }
    }
}

/// msgKey/msgParam → sessionWebhook 回复 body（仅覆盖文本回复两种形态：
/// text/markdown；卡片类等 msgKey 不适用，返回 `None` 走
/// robot 消息 API）。`sampleMarkdown` 的参数即流式降级卡片 `{title, text}`
///（[`build_stream_card`] 钉钉分支产物），与 webhook markdown 字段同形。
/// title 取正文首行摘要（G12），回退传入 title。
fn session_webhook_body(msg_key: &str, msg_param: &Value) -> Option<Value> {
    match msg_key {
        "sampleText" => Some(json!({
            "msgtype": "text",
            "text": { "content": msg_param["content"].as_str().unwrap_or_default() },
        })),
        "sampleMarkdown" => {
            let text = msg_param["text"].as_str().unwrap_or_default();
            let title = markdown_summary(text, msg_param["title"].as_str().unwrap_or("Ava"));
            Some(json!({
                "msgtype": "markdown",
                "markdown": { "title": title, "text": text },
            }))
        }
        _ => None,
    }
}

/// markdown 正文首行摘要：首个非空行，剥行首
/// markdown 标记（`#{1,6}` / `>` / `-` / `+` 后随空白，及成对包裹
/// `**` `__` `~~` `` ` `` `*` `_`），空结果回退 fallback。webhook 通知
/// 列表的 title 由此得出。
pub(super) fn markdown_summary(text: &str, fallback: &str) -> String {
    let Some(first) = text.lines().map(str::trim).find(|l| !l.is_empty()) else {
        return fallback.to_string();
    };
    let summary = strip_wrap_marker(strip_line_prefix(first)).trim();
    if summary.is_empty() {
        fallback.to_string()
    } else {
        summary.to_string()
    }
}

/// 行首标记剥离（`^(?:#{1,6}|>|[-+])\s+`）：标记后必须紧跟空白才剥离；
/// 全空白行剥离后为空串。
fn strip_line_prefix(line: &str) -> &str {
    let hash = line.bytes().take_while(|&b| b == b'#').count();
    let marker_len = if (1..=6).contains(&hash) {
        hash
    } else if matches!(line.as_bytes().first(), Some(b'>') | Some(b'-') | Some(b'+')) {
        1
    } else {
        return line;
    };
    let rest = &line[marker_len..];
    match rest.find(|c: char| !c.is_whitespace()) {
        // 无空白跟随不剥离；标记后全空白 → 剥离为空串。
        Some(0) | None => {
            if rest.trim().is_empty() {
                ""
            } else {
                line
            }
        }
        Some(idx) => &rest[idx..],
    }
}

/// 整行包裹标记剥离（`^(\*\*|__|~~|`|\*|_)(.+)\1$`）：成对标记内非空
/// 才剥离；长标记优先（`**` 先于 `*`，与正则交替序一致）。
fn strip_wrap_marker(line: &str) -> &str {
    for marker in ["**", "__", "~~", "`", "*", "_"] {
        if let Some(inner) = line
            .strip_prefix(marker)
            .and_then(|s| s.strip_suffix(marker))
            .filter(|s| !s.is_empty())
        {
            return inner;
        }
    }
    line
}

/// 入站消息回调学习出站目标信息：`robotCode` / `conversationType` /
/// `senderStaffId` 以 conversationId 与 senderStaffId 双键写入映射（群聊按
/// conversationId、单聊按 senderStaffId 回查发送）。学习成功总是打 info——
/// 钉钉单聊 conversationId 与群聊同以 `cid` 开头且 robotCode 常等于
/// clientId，学习结果是发送路由的唯一可靠依据，必须可观测（此日志即
/// 发送 404 的诊断锚点）。
pub(super) async fn learn_robot_code(
    robot_codes: &Mutex<HashMap<String, DingTalkTarget>>,
    client_id: &str,
    payload: &Value,
) {
    let data = payload["data"]
        .as_str()
        .and_then(|s| serde_json::from_str::<Value>(s).ok());
    let Some(data) = data else { return };
    let Some(robot_code) = data["robotCode"].as_str().filter(|s| !s.is_empty()) else {
        tracing::debug!(msg_id = data["msgId"].as_str().unwrap_or(""), "dingtalk inbound: no robotCode in data");
        return;
    };
    let conversation_type = data["conversationType"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(std::string::ToString::to_string);
    let sender = data["senderStaffId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(std::string::ToString::to_string);
    let entry = DingTalkTarget {
        robot_code: robot_code.to_string(),
        conversation_type: conversation_type.clone(),
        sender_staff_id: sender.clone(),
        session_webhook: data["sessionWebhook"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(std::string::ToString::to_string),
        webhook_expired_ms: data["sessionWebhookExpiredTime"].as_i64(),
        learned_at: Instant::now(),
    };
    let mut keys: Vec<String> = Vec::new();
    if let Some(cid) = data["conversationId"].as_str().filter(|s| !s.is_empty()) {
        keys.push(cid.to_string());
    }
    if let Some(sender) = sender {
        keys.push(sender);
    }
    if keys.is_empty() {
        return;
    }
    let mut map = robot_codes.lock().await;
    for key in keys {
        map.insert(key, entry.clone());
    }
    tracing::info!(
        robot_code,
        client_id,
        conversation_type = entry.conversation_type.as_deref().unwrap_or(""),
        sender_staff_id = entry.sender_staff_id.as_deref().unwrap_or(""),
        "dingtalk inbound target learned"
    );
}

/// 获取/刷新钉钉 OAuth token：带跨调用共享缓存（命中直接返回，未命中请求后写回），
/// 供 `DingTalkAdapter::get_token` 与 WS 监听循环（无 `self`）共用。
pub(super) async fn ensure_token(
    http: &reqwest::Client,
    client_id: &str,
    client_secret: &str,
    cache: &Mutex<Option<(String, Instant)>>,
) -> Result<String, ChannelError> {
    // 先查缓存；命中则直接返回，避免跨 await 持锁。
    {
        let token_lock = cache.lock().await;
        if let Some((token, expiry)) = &*token_lock {
            if expiry.elapsed() < Duration::from_secs(TOKEN_CACHE_SECS) {
                return Ok(token.clone());
            }
        }
    }
    let body = json!({
        "appKey": client_id,
        "appSecret": client_secret,
    });
    let resp = http
        .post(TOKEN_URL)
        .json(&body)
        .send()
        .await
        .map_err(|e| ChannelError::Network(e.to_string()))?
        .json::<Value>()
        .await
        .map_err(|e| ChannelError::Platform(e.to_string()))?;
    let token = resp["accessToken"]
        .as_str()
        .ok_or_else(|| {
            ChannelError::Auth(format!(
                "get token failed: {} (code={:?})",
                resp["message"].as_str().unwrap_or("unknown"),
                resp["code"]
            ))
        })?
        .to_string();
    // 网络调用完成后重新加锁写入缓存。
    *cache.lock().await = Some((token.clone(), Instant::now()));
    Ok(token)
}

/// 为文本字节补 UTF-8 BOM 前缀（已有时不重复）。钉钉客户端文本预览在
/// 无 BOM 时按本地编码（中文环境 GBK）解码，UTF-8 中文内容会显示乱码。
fn with_utf8_bom(bytes: Vec<u8>) -> Vec<u8> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return bytes;
    }
    let mut out = Vec::with_capacity(bytes.len() + 3);
    out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    out.extend_from_slice(&bytes);
    out
}

/// 钉钉媒体 `(mime, ext)` 推断：图片按魔数嗅探（兜底 jpeg）、语音 amr、
/// 视频 mp4、文件按扩展名细化（共享表 `adapter::file_mime_ext`）。
fn dt_media_mime(kind: &str, bytes: &[u8], file_name: Option<&str>) -> (String, String) {
    match kind {
        "image" => {
            let mime = super::sniff_image_mime(bytes).unwrap_or("image/jpeg");
            let ext = mime.strip_prefix("image/").unwrap_or("jpg");
            (mime.to_string(), ext.to_string())
        }
        "audio" => ("audio/amr".to_string(), "amr".to_string()),
        "video" => ("video/mp4".to_string(), "mp4".to_string()),
        _ => super::file_mime_ext(file_name.unwrap_or("")),
    }
}

/// 下载钉钉机器人消息媒体：`POST /v1.0/robot/messageFiles/download` 换取临时
/// `downloadUrl` 后立即 GET；落盘 `ava_channel_media/dt_{msg}_{code}.{ext}`
///（幂等：已存在直接复用）。任何一步失败返回 `None`（入站降级为占位文本，
/// 不阻断消息流程）。
async fn download_robot_media(
    http: &reqwest::Client,
    access_token: &str,
    download_code: &str,
    robot_code: &str,
    message_id: &str,
    kind: &str,
    file_name: Option<&str>,
) -> Option<(std::path::PathBuf, String)> {
    const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30);
    let resp = http
        .post(MEDIA_DOWNLOAD_URL)
        .header("x-acs-dingtalk-access-token", access_token)
        .json(&json!({ "downloadCode": download_code, "robotCode": robot_code }))
        .timeout(DOWNLOAD_TIMEOUT)
        .send()
        .await
        .inspect_err(|e| tracing::debug!(%e, message_id, "dingtalk media download: request failed"))
        .ok()?;
    let body: Value = resp.json().await.ok()?;
    let download_url = body["downloadUrl"].as_str()?;
    let bytes = http
        .get(download_url)
        .timeout(DOWNLOAD_TIMEOUT)
        .send()
        .await
        .inspect_err(|e| tracing::debug!(%e, message_id, "dingtalk media download: fetch failed"))
        .ok()?
        .bytes()
        .await
        .ok()?;
    if bytes.is_empty() || bytes.len() > MEDIA_DOWNLOAD_MAX_BYTES {
        tracing::debug!(size = bytes.len(), kind, message_id, "dingtalk media download: size rejected");
        return None;
    }
    let (mime, ext) = dt_media_mime(kind, &bytes, file_name);
    let dir = std::env::temp_dir().join("ava_channel_media");
    let sanitize = |s: &str| {
        s.chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect::<String>()
    };
    let code_key = sanitize(download_code);
    let msg_key = sanitize(message_id);
    let path = dir.join(format!("dt_{msg_key}_{code_key:.24}.{ext}"));
    if path.exists() {
        return Some((path, mime));
    }
    std::fs::create_dir_all(&dir).ok()?;
    std::fs::write(&path, &bytes).ok()?;
    tracing::debug!(message_id, size = bytes.len(), %mime, "dingtalk media downloaded");
    Some((path, mime))
}

/// WS 循环入站媒体注入：解析 `data` JSON → 命中可下载媒体 → 下载落盘 →
/// 注入 `ava_attachments` 后写回 `data` 字符串。任何失败静默跳过
///（消息保留占位文本链路入站，与飞书注入约定一致）。
///
/// 约束：picture 全场景可收；audio/video/file 仅人机单聊（conversationType=1）
/// 下发，群聊直接跳过（平台本就收不到，防御性处理）。
pub(super) async fn inject_dingtalk_media(
    http: &reqwest::Client,
    client_id: &str,
    client_secret: &str,
    token_cache: &Mutex<Option<(String, Instant)>>,
    val: &mut Value,
) {
    let Some(inner) = val["data"]
        .as_str()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
    else {
        return;
    };
    let msgtype = inner["msgtype"].as_str().unwrap_or("");
    // richText 图片经入站归一化（dingtalk_stream::normalize_inbound_shape）
    // 收敛为 content.downloadCodes，与 picture 同走图片下载路径。
    let att_kind = match msgtype {
        "picture" | "richText" => "image",
        "audio" | "video" | "file" => msgtype,
        _ => return,
    };
    if att_kind != "image" && inner["conversationType"].as_str() != Some("1") {
        return;
    }
    // 下载码集合：richText 多图 downloadCodes（原序）优先，回退常规单数
    // content.downloadCode（picture/audio/video/file）。
    let mut codes: Vec<String> = inner["content"]["downloadCodes"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if codes.is_empty() {
        if let Some(code) = inner["content"]["downloadCode"]
            .as_str()
            .filter(|s| !s.is_empty())
        {
            codes.push(code.to_string());
        }
    }
    if codes.is_empty() {
        return;
    }
    let file_name = inner["content"]["fileName"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let Ok(access_token) = ensure_token(http, client_id, client_secret, token_cache).await else {
        return;
    };
    let message_id = inner["msgId"].as_str().unwrap_or("");
    // 媒体下载 robotCode 与消息来源一致：优先入站 data.robotCode，回退 clientId。
    let robot_code = inner["robotCode"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(client_id);
    let mut attachments = Vec::new();
    for code in &codes {
        let Some((path, mime)) = download_robot_media(
            http,
            &access_token,
            code,
            robot_code,
            message_id,
            att_kind,
            file_name.as_deref(),
        )
        .await
        else {
            continue;
        };
        attachments.push(json!({
            "kind": att_kind,
            "path": path.to_string_lossy(),
            "mime": mime,
            "name": file_name,
        }));
    }
    if attachments.is_empty() {
        return;
    }
    let mut updated = inner;
    updated["ava_attachments"] = Value::Array(attachments);
    val["data"] = Value::String(updated.to_string());
}

impl ChannelAdapter for DingTalkAdapter {
    fn channel(&self) -> ChannelKind {
        ChannelKind::new(ChannelKind::DINGTALK)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities::dingtalk()
    }

    fn start(&self) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + '_>> {
        Box::pin(async move {
            self.stop().await?;
            let deps = super::dingtalk_stream::StreamDeps {
                client_id: self.config.client_id.clone(),
                client_secret: self.config.client_secret.clone().unwrap_or_default(),
                http: self.http.clone(),
                token_cache: self.token.clone(),
                event_tx: self.event_tx.clone(),
                robot_codes: self.robot_codes.clone(),
                markdown_title: self.config.markdown_title.clone(),
                seen_path: self.config.seen_path.clone(),
            };
            let (shutdown_tx, shutdown_rx) = broadcast::channel(1);
            {
                let mut lock = self.shutdown_tx.lock().await;
                *lock = Some(shutdown_tx);
            }
            // 连接监督循环自管重连（心跳超时/close/SYSTEM disconnect），仅
            // shutdown 信号到达时返回；无连接成功即中止的外层循环。
            tokio::spawn(super::dingtalk_stream::run(deps, shutdown_rx));
            Ok(())
        })
    }

    fn stop(&self) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + '_>> {
        Box::pin(async move {
            let mut lock = self.shutdown_tx.lock().await;
            if let Some(tx) = lock.take() {
                let _ = tx.send(());
            }
            Ok(())
        })
    }

    fn test_connection(&self) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + '_>> {
        Box::pin(async move { self.get_token().await.map(|_| ()) })
    }

    fn send_text<'a>(
        &'a self,
        target_id: &'a str,
        content: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            self.send_message(target_id, "sampleText", json!({ "content": content }))
                .await
        })
    }

    fn reply_text<'a>(
        &'a self,
        message_id: &'a str,
        content: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>> {
        Box::pin(async move { self.send_text(message_id, content).await })
    }

    fn send_delta<'a>(
        &'a self,
        target_id: &'a str,
        text: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move { self.stream_delta(target_id, text).await })
    }

    fn send_end<'a>(
        &'a self,
        target_id: &'a str,
        text: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>> {
        Box::pin(async move { self.stream_card_finish(target_id, text).await })
    }

    fn send_reasoning_delta<'a>(
        &'a self,
        target_id: &'a str,
        text: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move { self.stream_reasoning_delta(target_id, text).await })
    }

    fn send_tool_status<'a>(
        &'a self,
        target_id: &'a str,
        tool_name: &'a str,
        args: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async move { self.stream_tool_status(target_id, tool_name, args).await })
    }

    fn clear_stream_state<'a>(
        &'a self,
        target_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            // TurnEnd 兜底（正常回合的卡片已在 `send_end` 结算并移除状态，
            // 此处仅处理无最终回复的异常回合）：残留活卡冻结打断态，不给
            // 死回合新开气泡（interrupted 静默结算）。
            let state = self.ai_cards.lock().await.remove(target_id);
            if let Some(mut state) = state {
                if !state.downgraded && self.capability_available() {
                    let live = render_live(&state.segments);
                    let frozen = if live.trim().is_empty() {
                        EMPTY_MODEL_RESPONSE.to_string()
                    } else {
                        format!("{live}\n\n⏹️ 任务已打断")
                    };
                    if let Err(e) = self.card_finish(&mut state, &frozen).await {
                        tracing::debug!(%e, %target_id, "dingtalk residual card freeze failed");
                    }
                }
            }
            Ok(())
        })
    }

    /// 首响表情（add）：在入站消息上贴「🤔思考中」。开关
    /// `emotion_first_response` 关闭或同目标已有活跃表情时跳过；HTTP 为
    /// fire-and-forget（spawn，失败仅记日志），不阻塞首个流式增量上屏。
    fn add_typing_reaction<'a>(
        &'a self,
        target_id: &'a str,
        message_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            if !self.config.emotion_first_response
                || target_id.is_empty()
                || message_id.is_empty()
                || !self.register_emotion(target_id, message_id).await
            {
                return Ok(());
            }
            let http = self.http.clone();
            let token_cache = self.token.clone();
            let client_id = self.config.client_id.clone();
            let client_secret = self.config.client_secret.clone().unwrap_or_default();
            let robot_code = self.target_info_for(target_id).await.robot_code;
            let target = target_id.to_string();
            let msg = message_id.to_string();
            tokio::spawn(async move {
                let token = match ensure_token(&http, &client_id, &client_secret, &token_cache)
                    .await
                {
                    Ok(token) => token,
                    Err(e) => {
                        tracing::debug!(%e, %target, "dingtalk emotion reply: token failed");
                        return;
                    }
                };
                if let Err(e) = emotion_reply(&http, &token, &robot_code, &msg, &target).await {
                    tracing::debug!(%e, %target, "dingtalk emotion reply failed");
                }
            });
            Ok(())
        })
    }

    /// 首响表情撤回（recall）：TurnEnd 唯一移除点，awaited
    /// 防表情残留；无活跃表情（未添加 / 已撤 / 开关关闭）静默成功，失败
    /// 吞掉仅记日志，绝不阻塞回合收尾。
    fn remove_typing_reaction<'a>(
        &'a self,
        target_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            let Some(msg_id) = self.take_emotion(target_id).await else {
                return Ok(());
            };
            let token = match self.get_token().await {
                Ok(token) => token,
                Err(e) => {
                    tracing::debug!(%e, %target_id, "dingtalk emotion recall: token failed");
                    return Ok(());
                }
            };
            let robot_code = self.target_info_for(target_id).await.robot_code;
            if let Err(e) = emotion_recall(&self.http, &token, &robot_code, &msg_id, target_id)
                .await
            {
                tracing::debug!(%e, %target_id, "dingtalk emotion recall failed");
            }
            Ok(())
        })
    }

    fn send_card<'a>(
        &'a self,
        target_id: &'a str,
        card: Value,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            let info = self.target_info_for(target_id).await;
            if DingTalkTarget::is_group(target_id, Some(&info)) {
                // 群聊：走互动卡片（可被 update_card 按 cardBizId 更新）
                self.send_interactive_card(target_id, "2", None, card).await
            } else {
                // 单聊：sampleMarkdown 机器人消息（send_message 按学习型别
                // 路由到 oToMessages，userIds 用学习的 staffId）
                self.send_message(target_id, "sampleMarkdown", card).await
            }
        })
    }

    fn update_card<'a>(
        &'a self,
        message_id: &'a str,
        card: Value,
    ) -> Pin<Box<dyn Future<Output = Result<(), ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            if message_id.is_empty() {
                // sessionWebhook 直发的单聊 markdown 没有卡片实例（收据为
                // 空串），不可更新：立即报错让调用方回退直发全文。此前空
                // bizId 会打到平台侧产生幻觉成功/空卡片，最终全文被吞。
                return Err(ChannelError::Platform(
                    "update card failed: empty message id (not an updatable card)".to_string(),
                ));
            }
            let token = self.get_token().await?;
            let body = json!({
                "cardBizId": message_id,
                "cardData": card.to_string(),
            });
            let resp = self
                .http
                .put(CARD_UPDATE_URL)
                .header("x-acs-dingtalk-access-token", token)
                .json(&body)
                .send()
                .await
                .map_err(|e| ChannelError::Network(e.to_string()))?;
            if resp.status().is_success() {
                Ok(())
            } else {
                Err(ChannelError::Platform(format!(
                    "update card failed: {}",
                    resp.text().await.unwrap_or_default()
                )))
            }
        })
    }

    fn send_file<'a>(
        &'a self,
        target_id: &'a str,
        file_path: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            let extension = std::path::Path::new(file_path)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_lowercase();
            let is_image = matches!(
                extension.as_str(),
                "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp"
            );
            if is_image {
                let media_id = self.upload_media(file_path, "image").await?;
                self.send_message(target_id, "sampleImageMsg", json!({ "photoURL": media_id }))
                    .await
            } else {
                // sampleFile 的 fileType 是客户端选择预览器的依据（实测 bot 发
                // fileType="txt" 可内联文本预览）；官方白名单（xlsx/pdf/zip/
                // rar/doc/docx）不含 md/html，直接上报会降级为外部下载。文本类
                // 扩展名改报 "txt" 换取内联预览，fileName 保持真实扩展名。
                let text_like =
                    matches!(extension.as_str(), "md" | "markdown" | "html" | "htm" | "txt");
                let media_id = if text_like {
                    let file_name = std::path::Path::new(file_path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("file")
                        .to_string();
                    let bytes = std::fs::read(file_path)
                        .map_err(|e| ChannelError::Config(format!("read file failed: {e}")))?;
                    self.upload_media_bytes(with_utf8_bom(bytes), file_name, "file")
                        .await?
                } else {
                    self.upload_media(file_path, "file").await?
                };
                let file_type = if text_like {
                    "txt".to_string()
                } else {
                    extension.clone()
                };
                self.send_message(
                    target_id,
                    "sampleFile",
                    json!({
                        "mediaId": media_id,
                        "fileName": std::path::Path::new(file_path)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("file"),
                        "fileType": file_type,
                    }),
                )
                .await
            }
        })
    }

    fn get_group_members<'a>(
        &'a self,
        group_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Value, ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            let token = self.get_token().await?;
            let url = format!(
                "https://api.dingtalk.com/v1.0/im/sceneGroups/members/search?openConversationId={group_id}&maxResults=100"
            );
            let resp = self
                .http
                .post(url)
                .header("x-acs-dingtalk-access-token", token)
                .send()
                .await
                .map_err(|e| ChannelError::Network(e.to_string()))?
                .json::<Value>()
                .await
                .map_err(|e| ChannelError::Platform(e.to_string()))?;
            if resp.get("memberUserIds").is_some() || resp.get("memberContacts").is_some() {
                Ok(resp)
            } else {
                Err(ChannelError::Platform(format!(
                    "get group members failed: {resp}"
                )))
            }
        })
    }

    fn get_group_bots<'a>(
        &'a self,
        group_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Value, ChannelError>> + Send + 'a>> {
        Box::pin(async move {
            let token = self.get_token().await?;
            let url = format!(
                "https://api.dingtalk.com/v1.0/robot/getBotListInGroup?openConversationId={group_id}"
            );
            let resp = self
                .http
                .post(url)
                .header("x-acs-dingtalk-access-token", token)
                .send()
                .await
                .map_err(|e| ChannelError::Network(e.to_string()))?
                .json::<Value>()
                .await
                .map_err(|e| ChannelError::Platform(e.to_string()))?;
            if resp.get("chatbotInstanceVOList").is_some() {
                Ok(resp)
            } else {
                Err(ChannelError::Platform(format!(
                    "get group bots failed: {resp}"
                )))
            }
        })
    }

    fn set_event_sender(&self, tx: UnboundedSender<(ChannelKind, Value)>) {
        if let Ok(mut lock) = self.event_tx.lock() {
            *lock = Some(tx);
        }
    }
}

#[cfg(test)]
#[path = "dingtalk_tests.rs"]
mod tests;
