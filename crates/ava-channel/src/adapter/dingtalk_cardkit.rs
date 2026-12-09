//! 钉钉 AI 卡片生命周期与 renderLive 渲染。
//!
//! 生命周期（flowStatus 状态机：`1` 处理中 / `2` 输入中 /
//! `3` 已完成 / `5` 已失败）：create（POST /v1.0/card/instances，
//! callbackType=STREAM，不带正文）与 deliver（POST
//! /v1.0/card/instances/deliver，群 `IM_GROUP.{cid}` / 单聊
//! `IM_ROBOT.{staffId}` + extension.dynamicSummary）分离；首个流式帧前置
//! PUT instances 置「输入中」；流式帧 PUT /v1.0/card/streaming 为
//! `isFull=true` 全量帧（非末帧裁尾换行，防止半截帧渲染出 `<br>` 后被
//! 下一帧纠正的闪烁）；finish = finalize 帧 + FINISHED instances
//!（cardUpdateOptions.updateCardDataByKey）。回合级错误终止（fail =
//! FAILED）在 ava 分发器中无对应事件，不涉及。
//!
//! 瞬时限流（HTTP 429 或响应含 qps/limit）退避 2s 重试一次（保 finalize
//! 帧存活）；403/权限类失败触发 [`CardCapability`] 进程级熔断：置位后
//! 所有卡片动作跳过，回复全部转 markdown 直发。
//!
//! 渲染（renderLive 模型）：工具行并入正文流，连续工具行合并为一个
//! blockquote（`> ⚙️ {name} 执行中…` → `> ⚙️ {name} ✓`），文本段 trim 后
//! 以空行分隔；markdown 表格前须有空行否则钉钉不渲染（normalize）。
//!
//! 结构：payload 构造、normalize、render_live、熔断判定均为纯函数直接
//! 单测；HTTP 封装（含 QPS 重试）由适配器（dingtalk.rs）取 token
//! 后传入，不放开适配器私有方法可见性（对齐 feishu_cardkit）。

use std::time::Duration;

use serde_json::{json, Value};
use uuid::Uuid;

use super::dingtalk::system_now_ms;
use super::ChannelError;

/// 建卡端点（POST /v1.0/card/instances）。
pub(super) const CARD_INSTANCES_URL: &str = "https://api.dingtalk.com/v1.0/card/instances";

/// 投放端点（POST /v1.0/card/instances/deliver）。
pub(super) const CARD_DELIVER_URL: &str = "https://api.dingtalk.com/v1.0/card/instances/deliver";

/// 流式更新端点（PUT /v1.0/card/streaming）。
pub(super) const CARD_STREAMING_URL: &str = "https://api.dingtalk.com/v1.0/card/streaming";

/// 钉钉官方内置 AI 卡片模板（默认，开箱即用，无需用户自建模板）。
pub(super) const OFFICIAL_AI_CARD_TEMPLATE_ID: &str =
    "02fcf2f4-5e02-4a85-b672-46d1f715543e.schema";

/// 官方模板的正文流式变量名（自建模板默认 `content`，经配置覆盖）。
pub(super) const OFFICIAL_AI_CARD_CONTENT_KEY: &str = "msgContent";

/// 自建模板正文流式变量默认名（须与模板「输入中」状态绑定的变量一致）。
pub(super) const DEFAULT_CONTENT_KEY: &str = "content";

/// flowStatus：输入中（首个流式帧前置 instances PUT，绑定流式组件的活跃态）。
pub(super) const FLOW_INPUTING: &str = "2";

/// flowStatus：已完成（finalize 帧 + FINISHED instances 收尾）。
pub(super) const FLOW_FINISHED: &str = "3";

/// 流式权限点（熔断原因文案用）。
const STREAMING_PERMISSION: &str = "Card.Streaming.Write";

/// 限流退避时长。
const QPS_BACKOFF_MS: u64 = 2_000;

/// 卡片请求方法（instances 建卡/投放 POST，instances 状态与 streaming PUT）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CardMethod {
    Post,
    Put,
}

impl CardMethod {
    fn label(self) -> &'static str {
        match self {
            Self::Post => "POST",
            Self::Put => "PUT",
        }
    }
}

/// 卡片投放空间（决定 `openSpaceId` 前缀与投放模型字段）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DeliverScope {
    /// 群聊空间（openConversationId 以 `cid` 开头）。
    Group,
    /// 单聊机器人空间。
    Robot,
}

impl DeliverScope {
    /// 从钉钉出站 target_id 推断投放空间（群 openConversationId 以 `cid` 开头）。
    pub(super) fn from_target(target_id: &str) -> Self {
        if target_id.starts_with("cid") {
            Self::Group
        } else {
            Self::Robot
        }
    }
}

/// AI 卡片能力熔断：403/权限类失败为永久性
/// 能力缺失，置位后本进程不再尝试任何卡片动作（回复全部转 markdown）。
#[derive(Debug, Default)]
pub(super) struct CardCapability {
    blocked_reason: Option<String>,
}

impl CardCapability {
    /// 熔断是否未打开。
    pub(super) fn available(&self) -> bool {
        self.blocked_reason.is_none()
    }

    /// 熔断原因（打开后才有）。
    pub(super) fn reason(&self) -> Option<&str> {
        self.blocked_reason.as_deref()
    }

    /// 记录一次失败：命中永久性能力缺失（403/权限拒绝 且 与卡片端点相关，
    /// 双正则判定）时打开熔断并返回 true。
    pub(super) fn record_failure(&mut self, message: &str) -> bool {
        let permission_denied = message.contains("403")
            || message.contains("AccessTokenPermissionDenied")
            || message.contains("AccessDenied");
        let card_related = message.to_lowercase().contains("card");
        if !(permission_denied && card_related) {
            return false;
        }
        self.blocked_reason = Some(if message.contains(STREAMING_PERMISSION) {
            format!("缺少钉钉应用权限 {STREAMING_PERMISSION}")
        } else {
            format!(
                "钉钉 AI Card 权限不可用：{}",
                message.chars().take(180).collect::<String>()
            )
        });
        true
    }
}

/// markdown 表格分隔行（`--- | :---: |` 形态）。
fn is_divider_row(line: &str) -> bool {
    let inner = line.trim().trim_start_matches('|').trim_end_matches('|');
    if !inner.contains('-') {
        return false;
    }
    inner.split('|').all(|cell| {
        let c = cell.trim();
        let c = c.strip_prefix(':').unwrap_or(c);
        let c = c.strip_suffix(':').unwrap_or(c);
        !c.is_empty() && c.chars().all(|ch| ch == '-')
    })
}

/// markdown 表格行（含至少一个 `|`）。
fn is_table_row(line: &str) -> bool {
    line.trim().contains('|')
}

/// 表格前补空行（钉钉 markdown 表格前无空行不渲染）。
fn ensure_table_blank_lines(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<&str> = Vec::with_capacity(lines.len());
    for (i, current) in lines.iter().enumerate() {
        let next = lines.get(i + 1).copied().unwrap_or("");
        let last_blank = out.last().map(|l| l.trim().is_empty()).unwrap_or(true);
        if is_table_row(current) && next.contains('|') && is_divider_row(next) && i > 0 && !last_blank
        {
            out.push("");
        }
        out.push(current);
    }
    out.join("\n")
}

/// 钉钉 markdown 正文归一（\r\n → \n + 表格前补空行）。
pub(super) fn normalize(content: &str) -> String {
    ensure_table_blank_lines(&content.replace("\r\n", "\n"))
}

/// 瞬时限流判定（HTTP 429 或响应体含 qps / too many / limit）。
fn is_qps_limit(status: u16, body: &str) -> bool {
    if status == 429 {
        return true;
    }
    let lower = body.to_lowercase();
    lower.contains("qps")
        || lower.contains("limit")
        || lower.split_whitespace().collect::<String>().contains("toomany")
}

/// 生成 `outTrackId`（wire 形态 `dshdt_{ts}_{rand}`）。
pub(super) fn gen_out_track_id() -> String {
    let rand = Uuid::new_v4().simple().to_string();
    format!("dshdt_{:x}_{:.10}", system_now_ms(), rand)
}

/// 生成流式帧幂等键 `guid`（形态 `{ts}_{rand}`，每次唯一）。
pub(super) fn gen_guid() -> String {
    let rand = Uuid::new_v4().simple().to_string();
    format!("{:x}_{:.8}", system_now_ms(), rand)
}

/// 建卡请求 body（POST instances：不带正文，流式回调 callbackType=STREAM，
/// 群/单聊 OpenSpace 双声明 supportForward）。
pub(super) fn build_create_body(out_track_id: &str, template_id: &str) -> Value {
    json!({
        "cardTemplateId": template_id,
        "outTrackId": out_track_id,
        "cardData": { "cardParamMap": { "config": "{\"autoLayout\":true}" } },
        "callbackType": "STREAM",
        "imGroupOpenSpaceModel": { "supportForward": true },
        "imRobotOpenSpaceModel": { "supportForward": true },
    })
}

/// 投放请求 body（POST deliver：群 `IM_GROUP.{cid}` 携 robotCode；单聊
/// `IM_ROBOT.{staffId}` 携 dynamicSummary 会话摘要）。
pub(super) fn build_deliver_body(
    out_track_id: &str,
    scope: DeliverScope,
    robot_code: &str,
    scope_target: &str,
) -> Value {
    match scope {
        DeliverScope::Group => json!({
            "outTrackId": out_track_id,
            "openSpaceId": format!("dtv1.card//IM_GROUP.{scope_target}"),
            "imGroupOpenDeliverModel": { "robotCode": robot_code },
        }),
        DeliverScope::Robot => json!({
            "outTrackId": out_track_id,
            "openSpaceId": format!("dtv1.card//IM_ROBOT.{scope_target}"),
            "imRobotOpenDeliverModel": {
                "spaceType": "IM_ROBOT",
                "robotCode": robot_code,
                "extension": { "dynamicSummary": "true" },
            },
        }),
    }
}

/// 卡片实例状态更新 body（PUT instances：INPUTING 前置 / FINISHED 收尾；
/// `finalize` 时附 updateCardDataByKey 让模板按 key 增量渲染）。
pub(super) fn build_instances_body(
    out_track_id: &str,
    flow_status: &str,
    content: &str,
    finalize: bool,
    content_key: &str,
) -> Value {
    let mut body = json!({
        "outTrackId": out_track_id,
        "cardData": { "cardParamMap": {
            "flowStatus": flow_status,
            (content_key): normalize(content),
            "staticMsgContent": "",
            "sys_full_json_obj": format!("{{\"order\":[\"{content_key}\"]}}"),
            "config": "{\"autoLayout\":true}",
        }},
    });
    if finalize {
        body["cardUpdateOptions"] = json!({ "updateCardDataByKey": true });
    }
    body
}

/// 流式全量帧 body（PUT streaming，isFull=true；非末帧裁尾换行防 `<br>`
/// 闪烁；`guid` 幂等键）。
pub(super) fn build_stream_frame_body(
    out_track_id: &str,
    guid: &str,
    content: &str,
    finished: bool,
    content_key: &str,
) -> Value {
    let fixed = normalize(content);
    let frame = if finished {
        fixed
    } else {
        fixed.trim_end_matches('\n').to_string()
    };
    json!({
        "outTrackId": out_track_id,
        "guid": guid,
        "key": content_key,
        "content": frame,
        "isFull": true,
        "isFinalize": finished,
        "isError": false,
    })
}

/// 单次卡片请求（不含重试）：成功返回 `None`，失败返回 `(status, body)`；
/// 网络错误直接抛出（不走 QPS 重试）。
async fn card_exec(
    http: &reqwest::Client,
    token: &str,
    method: CardMethod,
    url: &str,
    body: &Value,
) -> Result<Option<(u16, String)>, ChannelError> {
    let request = match method {
        CardMethod::Post => http.post(url),
        CardMethod::Put => http.put(url),
    }
    .header("x-acs-dingtalk-access-token", token)
    .json(body);
    let resp = request
        .send()
        .await
        .map_err(|e| ChannelError::Network(e.to_string()))?;
    if resp.status().is_success() {
        return Ok(None);
    }
    Ok(Some((resp.status().as_u16(), resp.text().await.unwrap_or_default())))
}

/// 卡片 API 调用：限流退避 2s 重试一次；最终失败抛出
/// 带 `status + body 摘要` 的平台错误（调用方据此做熔断判定）。
pub(super) async fn card_call(
    http: &reqwest::Client,
    token: &str,
    method: CardMethod,
    url: &str,
    body: &Value,
) -> Result<(), ChannelError> {
    let mut failure = card_exec(http, token, method, url, body).await?;
    if let Some((status, text)) = &failure {
        if is_qps_limit(*status, text) {
            tracing::info!(url, "dingtalk AI card rate-limited, backing off {QPS_BACKOFF_MS}ms");
            tokio::time::sleep(Duration::from_millis(QPS_BACKOFF_MS)).await;
            failure = card_exec(http, token, method, url, body).await?;
        }
    }
    match failure {
        None => Ok(()),
        Some((status, text)) => Err(ChannelError::Platform(format!(
            "card {} {url} failed {status}: {}",
            method.label(),
            text.chars().take(300).collect::<String>(),
        ))),
    }
}

/// live 视图分段（chunk 文本与工具行，按到达序）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LiveSegment {
    /// 正文增量段（相邻增量合并）。
    Text(String),
    /// 工具行（开始 → 完成回落 ✓）。
    Tool { name: String, done: bool },
}

/// renderLive：连续工具行合并为一个
/// blockquote（每行一个工具），文本段 trim 后按空行分隔。
pub(super) fn render_live(segments: &[LiveSegment]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut tool_group: Vec<String> = Vec::new();
    let flush_tools = |parts: &mut Vec<String>, tool_group: &mut Vec<String>| {
        if !tool_group.is_empty() {
            parts.push(
                tool_group
                    .iter()
                    .map(|line| format!("> {line}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            tool_group.clear();
        }
    };
    for seg in segments {
        match seg {
            LiveSegment::Tool { name, done } => {
                let mark = if *done { "✓" } else { "执行中…" };
                tool_group.push(format!("⚙️ {name} {mark}"));
            }
            LiveSegment::Text(text) => {
                flush_tools(&mut parts, &mut tool_group);
                if !text.trim().is_empty() {
                    parts.push(text.trim().to_string());
                }
            }
        }
    }
    flush_tools(&mut parts, &mut tool_group);
    parts.join("\n\n")
}

/// AI 卡片流式状态（每个 target 一份，由 dingtalk.rs 的 `ai_cards` 持有）。
#[derive(Debug)]
pub(super) struct AiCardState {
    /// 平台侧卡片实例唯一键（streaming/instances 更新据此寻址）。
    pub(super) out_track_id: String,
    /// live 视图分段（chunk 文本与工具行按到达序）。
    pub(super) segments: Vec<LiveSegment>,
    /// 上次上屏内容（内容未变化时跳过重复帧）。
    pub(super) last_flushed: String,
    /// 已结算到前序卡片的字符数（roll-over 后 live 视图按此偏移续写）。
    pub(super) carry_offset: usize,
    /// 下一帧滚动新卡（超长触发）。
    pub(super) needs_rollover: bool,
    /// 上次流式刷新时刻（节流锚点）。
    pub(super) last_flush: std::time::Instant,
    /// 首帧 INPUTING 前置是否已发。
    pub(super) inputing_started: bool,
    /// 本回合卡片不可用（建卡失败/降级/熔断）：后续增量 no-op，最终回复直发。
    pub(super) downgraded: bool,
}

impl AiCardState {
    /// 新建活跃状态（节流锚点起步；首个增量后由调用方强制首刷上屏）。
    pub(super) fn new(out_track_id: String) -> Self {
        Self {
            out_track_id,
            segments: Vec::new(),
            last_flushed: String::new(),
            carry_offset: 0,
            needs_rollover: false,
            last_flush: std::time::Instant::now(),
            inputing_started: false,
            downgraded: false,
        }
    }

    /// 降级占位状态（outTrackId 空；仅承载 downgraded 标记）。
    pub(super) fn degraded() -> Self {
        let mut state = Self::new(String::new());
        state.downgraded = true;
        state
    }

    /// 并入一块正文增量（相邻文本段合并）。
    pub(super) fn append_text(&mut self, delta: &str) {
        match self.segments.last_mut() {
            Some(LiveSegment::Text(text)) => text.push_str(delta),
            _ => self.segments.push(LiveSegment::Text(delta.to_string())),
        }
    }

    /// 追加一行工具开始（`⚙️ {name} 执行中…`）。
    pub(super) fn push_tool(&mut self, name: &str) {
        self.segments.push(LiveSegment::Tool {
            name: name.to_string(),
            done: false,
        });
    }

    /// 工具完成回落（首个同名未完成行置 ✓；渠道事件仅含工具名，
    /// 无 callId 可寻址）。
    pub(super) fn finish_tool(&mut self, name: &str) {
        if let Some(LiveSegment::Tool { done, .. }) = self
            .segments
            .iter_mut()
            .find(|s| matches!(s, LiveSegment::Tool { name: n, done: false } if n == name))
        {
            *done = true;
        }
    }

    /// live 视图 roll-over 后的余段（按 chars 跳过已结算偏移）。
    pub(super) fn content_after_carry(&self) -> String {
        render_live(&self.segments)
            .chars()
            .skip(self.carry_offset)
            .collect()
    }
}

#[cfg(test)]
#[path = "dingtalk_cardkit_tests.rs"]
mod tests;
