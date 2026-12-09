//! 组队生成服务：根据用户主题经 LLM 生成团队成员角色配置。
//!
//! 单一职责：主题 + 团队形态 → LLM → 成员配置数组；**本模块不落盘**（不写智能体
//! 广场、不建团队）。落盘由调用方 `AgentTeamService::generate_members` 承担：
//! 生成结果以 `source=user` 写入智能体广场，并把真实 `agent_type` 回填到
//! [`GeneratedMember::agent_type`]。
//! 生成机制如下
//! 按形态强制约束的 prompt + JSON 数组输出 + markdown 围栏剥离。
//! LLM 调用对齐 autotitle 先例：非流式 + 显式关思考（思考型端点默认开思考会
//! 吃满输出 token 导致空正文）+ 超时保护。

use std::sync::Arc;
use std::time::Duration;

use ava_providers::{InputMessage, MessageRequest, Provider, ThinkingConfig, ThinkingKind};

use crate::agent_team::model::{MemberRole, TeamMode};

/// 组队生成的成员配置。
///
/// `agent_type` 由落盘阶段（`AgentTeamService::generate_members`）回填为智能体
/// 广场的真实 id；`formation` 自身不落盘，生成时该字段为 `None`。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GeneratedMember {
    /// 成员显示名。
    pub name: String,
    /// 团队内角色（snake_case：planner/worker/moderator/participant/observer）。
    pub role: MemberRole,
    /// 成员背景（含职责与性格特点，作为成员简报补充）。
    pub background: String,
    /// 落盘后的智能体广场 id（`agent_<uuid>`）；未落盘时为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
}

/// 默认生成数量。
pub const DEFAULT_COUNT: usize = 3;
/// 生成数量上限。
pub const MAX_COUNT: usize = 8;

/// 超时基线：覆盖模型冷启动与首字节等待。
const TIMEOUT_BASE: Duration = Duration::from_secs(60);
/// 每个角色的额外预算：角色背景描述长度随人数线性增长。
const TIMEOUT_PER_MEMBER: Duration = Duration::from_secs(30);
/// 单次 LLM 调用生成的成员数上限：单批输出过多角色时正文冗长易超时，
/// 超出按 [`batch_plan`] 拆批多次生成（各批超时预算独立计时、随批累加）。
const MAX_PER_GENERATION: usize = 4;
/// 输出 token 上限：3-8 个角色的 JSON 正文足够。
const MAX_TOKENS: u32 = 2048;
/// 采样温度（0.7，保证角色多样性）。
const TEMPERATURE: f32 = 0.7;

/// 按生成人数推导超时预算（3 人=150s，4 人=180s）。
///
/// 组队生成输出量随人数线性增长（每个角色含长背景描述），固定 30s 对 3 人
/// 已临界、对 8 人必然超时；按人数放大既覆盖真实耗时，又保留上限防挂死。
pub fn timeout_for(count: usize) -> Duration {
    TIMEOUT_BASE + TIMEOUT_PER_MEMBER * count as u32
}

/// 拆批计划：把目标人数拆为若干次生成调用，每批不超过 [`MAX_PER_GENERATION`]。
///
/// 例：8 → [4, 4]，5 → [4, 1]，4 → [4]，3 → [3]。多次生成的超时预算按批
/// 独立计时并累加（总允许时长 = Σ timeout_for(批大小)），避免单笔大预算
/// 长时间挂死；续批 prompt 携带已生成成员保证角色互补不重复。
fn batch_plan(count: usize) -> Vec<usize> {
    let full = count / MAX_PER_GENERATION;
    let rest = count % MAX_PER_GENERATION;
    let mut plan = vec![MAX_PER_GENERATION; full];
    if rest > 0 {
        plan.push(rest);
    }
    plan
}

/// 数量入参收敛：缺省取默认值，clamp 到 `[1, MAX_COUNT]`。
pub fn clamp_count(count: Option<usize>) -> usize {
    count.unwrap_or(DEFAULT_COUNT).clamp(1, MAX_COUNT)
}

/// 按团队形态生成角色强制约束（从 `role_requirements`/`label` 派生，单一事实源）。
fn mode_constraint(mode: TeamMode) -> String {
    let (need_planner, need_moderator, min_participants) = mode.role_requirements();
    let mut lines = vec![format!(
        "【强制约束】{}形态的成员角色组合必须满足：",
        mode.label()
    )];
    if need_planner {
        lines.push("- 恰好 1 个 'planner'（规划者，负责任务拆解与共识草案起草）；".to_string());
    }
    if need_moderator {
        lines.push("- 恰好 1 个 'moderator'（主持者，负责流程主持与最终裁决）；".to_string());
    }
    lines.push(format!(
        "- 至少 {min_participants} 个 'participant'（参与者）；"
    ));
    lines.push("- 可选：'worker'（执行者）或 'observer'（观察者）；".to_string());
    lines.join("\n")
}

/// 组队生成 prompt：角色定位 + 主题/形态 + 强制约束 + 已生成成员（续批）+ JSON 输出要求。
///
/// `existing` 非空时为续批生成：列出已确定成员，要求新角色互补、不重复生成
/// 同名或同类核心角色（如形态强制「恰好 1 个 planner」时避免续批再出 planner）。
fn build_prompt(topic: &str, mode: TeamMode, count: usize, existing: &[GeneratedMember]) -> String {
    let mode_label = mode.label();
    let constraint = mode_constraint(mode);
    let mut out = format!(
        "你是一个专业的智能体团队设计师。请为以下团队协作场景生成 {count} 个具有代表性、专业且互补的智能体角色：\n\n\
         团队任务主题：{topic}\n\
         团队协作类型：{mode_label}\n\n\
         {constraint}\n\n"
    );
    if !existing.is_empty() {
        out.push_str(
            "【已生成成员】以下成员已确定，不要再生成同名或职责重叠的角色，新角色须与其互补：\n",
        );
        for m in existing {
            let bg: String = m.background.chars().take(40).collect();
            out.push_str(&format!("- {}（{}）：{}\n", m.name, m.role.as_str(), bg));
        }
        out.push('\n');
    }
    out.push_str(
        "通用要求：\n\
         1. 角色应当具备鲜明的性格和专业背景，与主题强相关。\n\
         2. 角色之间应当有潜在的观点冲突或协作空间。\n\
         3. 每个角色必须分配一个 'agent_type'，可选值：'planner'、'worker'、'moderator'、'participant'、'observer'。\n\
         4. 请直接返回 JSON 数组，不要包含任何解释文字，也不要使用 Markdown 代码块标记。\n\
         5. 每个对象必须包含三个字段：'name'（角色名）、'agent_type'（类型）、'background'（详细背景，含职责与性格特点）。\n\n\
         示例输出格式：\n\
         [\n  {{\"name\": \"张三\", \"agent_type\": \"planner\", \"background\": \"拥有20年分布式系统经验，性格严谨，负责整体方案拆解与共识草案起草\"}}\n]",
    );
    out
}

/// 剥离 markdown 代码块（```json …``` 或 ``` …``` 包裹），无围栏时原样 trim。
///
/// LLM 常见输出形态是解释文字 + 围栏内 JSON；取首个围栏的内部内容。
fn strip_markdown_fence(content: &str) -> &str {
    let trimmed = content.trim();
    if let Some(start) = trimmed.find("```") {
        let after = &trimmed[start + 3..];
        // 跳过语言标记行（如 "json"）。
        let body = match after.find('\n') {
            Some(idx) => &after[idx + 1..],
            None => after,
        };
        let end = body.rfind("```").unwrap_or(body.len());
        return body[..end].trim();
    }
    trimmed
}

/// 错误信息用的原始内容截断（按码点，多字节安全）。
fn truncate_for_error(raw: &str) -> String {
    const LIMIT: usize = 500;
    if raw.chars().count() <= LIMIT {
        return raw.to_string();
    }
    let mut out: String = raw.chars().take(LIMIT).collect();
    out.push('…');
    out
}

/// LLM 原始成员对象（agent_type 先以字符串接收，再校验枚举）。
#[derive(serde::Deserialize)]
struct RawMember {
    name: String,
    #[serde(rename = "agent_type")]
    agent_type: String,
    #[serde(default)]
    background: String,
}

/// 解析 LLM 输出为成员配置数组：markdown 围栏剥离 → JSON 反序列化 → 字段清洗。
///
/// - `name` trim 后为空拒绝；
/// - `agent_type` trim + 小写后经 serde 反序列化校验（非法值报错，不静默归一）；
/// - 空数组报错；超过 `MAX_COUNT` 截断。
pub fn parse_members(raw: &str) -> Result<Vec<GeneratedMember>, String> {
    let json_str = strip_markdown_fence(raw);
    let raws: Vec<RawMember> = serde_json::from_str(json_str).map_err(|e| {
        format!(
            "解析生成角色失败: {e}；原始内容: {}",
            truncate_for_error(raw)
        )
    })?;
    let mut members = Vec::with_capacity(raws.len());
    for m in raws {
        let name = m.name.trim().to_string();
        if name.is_empty() {
            return Err("生成角色的 name 为空".to_string());
        }
        let role: MemberRole = match m.agent_type.trim().to_lowercase().as_str() {
            "planner" => MemberRole::Planner,
            "worker" => MemberRole::Worker,
            "moderator" => MemberRole::Moderator,
            "participant" => MemberRole::Participant,
            "observer" => MemberRole::Observer,
            other => return Err(format!("生成角色的 agent_type 无效: {other}")),
        };
        members.push(GeneratedMember {
            name,
            role,
            background: m.background.trim().to_string(),
            agent_type: None,
        });
    }
    if members.is_empty() {
        return Err("LLM 未生成任何角色".to_string());
    }
    members.truncate(MAX_COUNT);
    Ok(members)
}

/// 组队生成：根据主题与团队形态，经 LLM 生成成员角色配置。
///
/// 超出 [`MAX_PER_GENERATION`] 的人数拆为多次生成调用（[`batch_plan`]）：
/// 每批预算独立计时（累加），续批 prompt 携带已生成成员保证互补；任何一批
/// 失败整体失败。provider/model 由调用方经 `SessionService` 解析（跟随默认
/// 模型）；任何失败以中文错误信息透出，不做静默兜底（失败可见优于错误数据）。
pub async fn generate_members(
    provider: Arc<dyn Provider>,
    model: String,
    topic: &str,
    mode: TeamMode,
    count: usize,
) -> Result<Vec<GeneratedMember>, String> {
    let count = clamp_count(Some(count));
    let plan = batch_plan(count);
    let mut members: Vec<GeneratedMember> = Vec::with_capacity(count);
    for (idx, batch) in plan.iter().enumerate() {
        let request = MessageRequest {
            model: model.clone(),
            max_tokens: MAX_TOKENS,
            messages: vec![InputMessage::user_text(build_prompt(
                topic, mode, *batch, &members,
            ))],
            stream: false,
            temperature: Some(TEMPERATURE),
            thinking: Some(ThinkingConfig {
                kind: ThinkingKind::Disabled,
            }),
            ..MessageRequest::default()
        };
        let budget = timeout_for(*batch);
        let budget_secs = budget.as_secs();
        let raw = tokio::time::timeout(budget, provider.send_message(&request, None))
            .await
            .map_err(|_| {
                format!(
                    "组队生成超时（第 {}/{total} 批，预算 {budget_secs}s），请稍后重试",
                    idx + 1,
                    total = plan.len(),
                )
            })?
            .map_err(|e| format!("组队生成调用失败: {e}"))?
            .text();
        let mut parsed = parse_members(&raw)?;
        parsed.truncate(*batch);
        members.extend(parsed);
    }
    members.truncate(count);
    Ok(members)
}

#[cfg(test)]
#[path = "formation_tests.rs"]
mod tests;
