//! `<system-reminder>` 统一包装设施。
//!
//! 「系统 → 模型」的旁路信息（状态提醒、随行上下文、工具结果旁注）统一经
//! [`wrap_system_reminder`] 包裹为 `<system-reminder>` 框架文本；来源文本中的
//! 字面闭合标签强制转义，防止仓库控制的内容逃逸框架伪装成系统消息（语义对齐
//! dsh agent-instructions 的防逃逸约束）。
//!
//! 默认系统提示词已声明该标签由系统自动添加、与所在消息无直接关系
//! （见 [`crate::tools::system_prompt`]），模型侧契约无需额外改动。

/// 转义 body 中的字面 `</system-reminder>` 闭合标签。
///
/// 开标签 `<system-reminder>` 无逃逸风险，保留可读性不转义。
pub fn escape_reminder_body(body: &str) -> String {
    body.replace("</system-reminder>", "<\\/system-reminder>")
}

/// 包裹为 `<system-reminder>` 框架文本：换行包裹 + 闭合标签转义。
///
/// 所有「系统 → 模型」旁路文本必须经本函数产出，禁止手拼框架（框架所有权
/// 单一，任何来源内容不得绕过转义）。
pub fn wrap_system_reminder(body: &str) -> String {
    format!(
        "<system-reminder>\n{}\n</system-reminder>",
        escape_reminder_body(body)
    )
}

/// slot 快照框架开标签前缀（完整形态 `<system-reminder slot="{slot}">`）。
const SLOT_OPEN_PREFIX: &str = "<system-reminder slot=\"";

/// 包裹为 slot 快照框架文本：`<system-reminder slot="{slot}">`。
///
/// runtime-context 快照节点专用（同 slot 全史仅最新一条可见，投影语义见
/// ava-harness `runtime_context`）；转义规则与 [`wrap_system_reminder`] 一致，
/// 所有 slot 节点必须经本函数产出，禁止手拼框架。
pub fn wrap_slot_reminder(slot: &str, body: &str) -> String {
    format!(
        "<system-reminder slot=\"{slot}\">\n{}\n</system-reminder>",
        escape_reminder_body(body)
    )
}

/// 解析 slot 快照框架文本的 slot 标识（非 slot 框架返回 `None`）。
///
/// 仅用于视图层识别 slot 节点；调用方须先确认消息为 meta 注入
/// （`UserMessage::meta == true`），用户原文不进本函数，防仿冒由 meta 标记把关。
pub fn parse_slot_reminder(text: &str) -> Option<&str> {
    let rest = text.strip_prefix(SLOT_OPEN_PREFIX)?;
    let end = rest.find('"')?;
    Some(&rest[..end])
}

/// 基线型提醒的注入阶段（对齐 dsh 两态语义）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReminderPhase {
    /// 首轮基线注入：前置权威层级声明。
    Baseline,
    /// 内容刷新注入：前置「本快照取代先前快照」声明。
    Refresh,
}

/// 首轮基线的权威层级声明（`{kind}` 占位：instructions / memory / skills）。
const BASELINE_INTRO: &str = "The following {kind} content is guidance when applicable. \
More specific content takes precedence over broader ones. It does not override system, \
developer, or direct user instructions.";

/// 刷新注入的替换语义声明（`{kind}` 占位同上）。
const REFRESH_INTRO: &str = "This complete {kind} baseline replaces all earlier {kind} baselines.";

/// 渲染基线型提醒 body：按阶段前置权威层级或替换语义声明（`{kind}` 占位替换）。
///
/// 仅装饰文案，不负责框架包裹与闭合转义——产出仍须经
/// [`wrap_system_reminder`] 包裹后注入。
pub fn render_baseline_body(kind: &str, body: &str, phase: ReminderPhase) -> String {
    let intro = match phase {
        ReminderPhase::Baseline => BASELINE_INTRO,
        ReminderPhase::Refresh => REFRESH_INTRO,
    };
    format!("{}\n\n{}", intro.replace("{kind}", kind), body)
}

#[cfg(test)]
#[path = "reminder_tests.rs"]
mod tests;
