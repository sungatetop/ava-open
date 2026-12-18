//! 会话自动命名（借鉴 OpenWorker `conversations.py` 的 `title_from`）。
//! 基于会话首条用户消息生成标题。

use ava_harness::transcript::UserPartition;

use crate::sessions::SessionService;

/// 从首条消息生成会话标题。
///
/// 规则：
/// - 去掉首尾空白与换行；
/// - 若过长则截断到 `max_chars`；
/// - 空消息返回 None（不覆盖既有标题）。
pub fn title_from(first_message: &str, max_chars: usize) -> Option<String> {
    let trimmed = first_message
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().count() <= max_chars {
        Some(trimmed)
    } else {
        let mut cut: String = trimmed.chars().take(max_chars).collect();
        cut.push('…');
        Some(cut)
    }
}

/// lazy creation 占位标题（未命名会话的兜底名，与 `sessions.rs` 创建路径同源）。
pub(super) const PLACEHOLDER_TITLE: &str = "新会话";

/// 是否参与首条消息自动命名：仅空标题或占位「新会话」参与。
///
/// 显式命名的会话一律不参与，避免自动标题覆盖显式标题——包括 HTTP
/// `POST /v1/sessions` 的 `title`、butler `create_session` 派发 worker 时写入的
/// 任务摘要标题，以及用户 rename 过的会话。
pub(super) fn needs_title(current: &str) -> bool {
    current.is_empty() || current == PLACEHOLDER_TITLE
}

/// 标题模型解析（P2-b-1，策略表单源）：`autotitle` 场景优先 →
/// `conversation` 场景 → 装配期兜底（`SessionService.default_model`）。
/// `partition`：spawn 调用方捕获的请求身份分区（autotitle 随回合启动，
/// 与回合分区同源）。
pub(in crate::sessions) fn resolve_title_model(
    svc: &SessionService,
    partition: &UserPartition,
) -> String {
    svc.model_store
        .as_ref()
        .and_then(|store| {
            store
                .policy_get(partition, "autotitle")
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    store
                        .policy_get(partition, "conversation")
                        .filter(|s| !s.is_empty())
                })
        })
        .unwrap_or_else(|| svc.default_model.clone())
}

/// 标题最大字符数（码点）：runtime 兜底截断与 LLM 输出清洗共用同一上限
/// （单源）。超长首条消息不再产出极长标题——无可用模型时兜底标题同样收敛
/// 到一行侧栏可读长度（UX 报告缺陷⑬）。
pub(super) const TITLE_MAX_CHARS: usize = 20;

/// LLM 语义标题生成（对齐 dsh `session-title-first-prompt-llm`）。
///
/// 首条消息开跑后异步调用会话当前模型生成语义标题：失败静默保留确定性
/// 兜底标题；提交经 CAS 守卫让位 rename 竞态；成功后广播 `sessions_changed`
/// 实时刷新前端侧栏。
pub(super) mod title_llm {
    use std::sync::Weak;
    use std::time::Duration;

    use ava_providers::{InputMessage, MessageRequest, ThinkingConfig, ThinkingKind};

    use super::{needs_title, title_from, TITLE_MAX_CHARS};
    use ava_harness::transcript::UserPartition;

use crate::sessions::SessionService;

    /// LLM 调用超时：单次调用超时视为该次失败。
    const TIMEOUT: Duration = Duration::from_secs(10);
    /// 总调用次数上限：首试超时/失败后延迟重试一次——慢端点冷启动或瞬时网络
    /// 抖动下 10s 首试易失败，不重试会让会话永久落回「全文截断」兜底标题
    /// （UX 报告缺陷⑬ P2）。fire-and-forget 任务，最坏 10s + 1s + 10s 可接受。
    const MAX_ATTEMPTS: u32 = 2;
    /// 重试间隔：给瞬时故障与冷启动端点留恢复窗口。
    const RETRY_DELAY: Duration = Duration::from_secs(1);
    /// 输出 token 上限：思考系端点（Qwen/DeepSeek）即使显式禁用思考，仍可能
    /// 把小预算耗在推理段导致正文为空（32 时实测清洗后为空）；放宽到 512，
    /// `normalize` 取首个非空行，正文安全折叠为一行标题。
    const MAX_TOKENS: u32 = 512;
    /// 标题输入预算（码点）：超长正文截断保头部，粘贴/日志噪音不拖垮调用。
    pub(super) const MAX_INPUT_CHARS: usize = 2000;

    const SYSTEM_PROMPT: &str = "你是 AI 编程助手会话的标题生成器。根据用户消息生成一行简短标题：\
纯文本，不带引号、Markdown 标记或控制字符；跟随消息语言（中文约 12 字，英文约 8 个词）；\
只输出标题本身，不要任何解释。";

    /// CAS 提交守卫：仅当当前标题仍处于兜底态（空 / 占位「新会话」/ spawn 前
    /// 捕获的兜底标题）才允许 LLM 标题覆盖；用户 rename 或显式命名则让位。
    pub(super) fn cas_allow(current: &str, expected: &str) -> bool {
        needs_title(current) || current == expected
    }

    /// 输入预算：按码点截断保留头部（多字节安全，不产生半个字符）。
    pub(super) fn budget_input(text: &str) -> String {
        text.chars().take(MAX_INPUT_CHARS).collect()
    }

    /// 剥离 ANSI 转义序列（对齐 dsh `normalizeSessionTitle`）：CSI 序列吞到
    /// 终止字节（0x40–0x7E），其余 ESC 序列吞掉随后一个字符兜底。
    fn strip_ansi(input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        let mut chars = input.chars();
        while let Some(c) = chars.next() {
            if c != '\u{1b}' {
                out.push(c);
                continue;
            }
            if let Some('[') = chars.next() {
                for f in chars.by_ref() {
                    if ('@'..='~').contains(&f) {
                        break;
                    }
                }
            }
        }
        out
    }

    /// 剥离思考系端点内联的 `<think>…</think>` 段：已闭合剥段体取剩余，
    /// 未闭合视为全部是思考内容（返回空，由调用方按失败兜底）。
    fn strip_think(raw: &str) -> &str {
        let s = raw.trim_start();
        let Some(rest) = s.strip_prefix("<think>") else {
            return s;
        };
        match rest.find("</think>") {
            Some(idx) => rest[idx + "</think>".len()..].trim_start(),
            None => "",
        }
    }

    /// LLM 输出清洗：剥离内联思考段 → 取首个非空行 → 剥离 ANSI 与控制字符
    /// （C0/C1）→ 空白折叠 → 按码点截断；清洗后为空视为失败（复用
    /// `title_from` 的折叠截断语义）。
    pub(super) fn normalize(raw: &str) -> Option<String> {
        let first_line = strip_think(raw)
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())?;
        let cleaned: String = strip_ansi(first_line)
            .chars()
            .filter(|c| !c.is_control())
            .collect();
        title_from(&cleaned, TITLE_MAX_CHARS)
    }

    /// 首条消息开跑后异步生成 LLM 语义标题（fire-and-forget）。
    ///
    /// 依赖注入（spawn 期一次性捕获，任务内不持 `&SessionService`）：
    /// 请求身份分区（与回合分区同源，meta 写回不再随座位漂移）；
    /// 模型单源策略表（P2-b-1）——`autotitle` 场景优先，未配置回退
    /// `conversation`，再回退装配期兜底；provider 按该模型解析；meta 写回经
    /// `weak_self` 回读会话服务；事件复用渠道全局广播发送器。
    /// 任何一步不可用仅 `tracing::warn` 并放弃，不影响主请求。
    pub(in crate::sessions) fn spawn(
        svc: &SessionService,
        partition: &UserPartition,
        id: &str,
        first_message: &str,
        expected: &str,
    ) {
        let Some(weak) = svc.weak_self() else {
            tracing::debug!(session = %id, "title llm: weak_self 未装配，跳过");
            return;
        };
        let model = super::resolve_title_model(svc, partition);
        if model.is_empty() {
            tracing::warn!(session = %id, "title llm: 无可用模型，跳过");
            return;
        }
        let Some(provider) = svc
            .router
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .resolve_arc(&model)
        else {
            tracing::warn!(session = %id, %model, "title llm: 模型路由缺失，跳过");
            return;
        };
        // 事件复用渠道全局广播（channels.rs `sessions_changed` 同款；未装配
        // 渠道服务时标题仍会写 meta，仅前端不即时刷新）。
        let events = svc
            .channel_service
            .get()
            .and_then(Weak::upgrade)
            .map(|channels| channels.event_sender());

        let id = id.to_string();
        let partition = partition.clone();
        let input = budget_input(first_message);
        let expected = expected.to_string();
        tokio::spawn(async move {
            let request = MessageRequest {
                model: model.clone(),
                max_tokens: MAX_TOKENS,
                messages: vec![InputMessage::user_text(input)],
                system: Some(SYSTEM_PROMPT.to_string()),
                stream: false,
                // 工具级一行标题无需思考：显式关闭（Qwen/DeepSeek 系端点思考
                // 默认开启，会拖慢调用甚至吃满 32 输出 token 导致空正文）。
                thinking: Some(ThinkingConfig {
                    kind: ThinkingKind::Disabled,
                }),
                ..MessageRequest::default()
            };
            let mut raw = None;
            for attempt in 1..=MAX_ATTEMPTS {
                if attempt > 1 {
                    tokio::time::sleep(RETRY_DELAY).await;
                }
                match tokio::time::timeout(TIMEOUT, provider.send_message(&request, None)).await {
                    Ok(Ok(resp)) => {
                        raw = Some(resp.text());
                        break;
                    }
                    Ok(Err(e)) => {
                        tracing::warn!(session = %id, attempt, error = %e, "title llm: 调用失败");
                    }
                    Err(_) => {
                        tracing::warn!(session = %id, attempt, "title llm: 超时");
                    }
                }
            }
            let Some(raw) = raw else {
                return;
            };
            let Some(title) = normalize(&raw) else {
                tracing::warn!(session = %id, "title llm: 输出清洗后为空");
                return;
            };
            // CAS 写回：会话可能已被删除（upgrade 失败）或 rename（守卫让位）。
            let Some(svc) = weak.upgrade() else {
                return;
            };
            // 分区为 spawn 期捕获的请求身份分区（与回合同源，不随座位漂移）。
            let mut meta = svc.load_meta(&partition);
            let allowed = meta
                .get(&id)
                .map(|m| cas_allow(&m.title, &expected))
                .unwrap_or(false);
            if !allowed {
                tracing::info!(session = %id, "title llm: 标题已被用户变更，让位");
                return;
            }
            if let Some(m) = meta.get_mut(&id) {
                m.title = title.clone();
            }
            svc.save_meta(&partition, &meta);
            tracing::info!(session = %id, %title, "title llm: 语义标题已提交");
            if let Some(events) = events {
                let _ = events.send(serde_json::json!({
                    "type": "sessions_changed",
                    "session_id": id,
                }));
            }
        });
    }
}

#[cfg(test)]
#[path = "autotitle_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "autotitle_title_llm_tests.rs"]
mod title_llm_tests;
