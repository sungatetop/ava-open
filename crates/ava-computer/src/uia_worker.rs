//! UIA 底层执行器（Windows-only）：快照与语义动作的平台后端。
//!
//! `uiautomation` 的 COM 对象有线程亲和性（`UIAutomation`/`UIElement` 均非 Send），
//! 且 UIA 调用是同步跨进程调用（目标窗口无响应时会阻塞调用方）。因此所有 UIA
//! 访问统一经 [`crate::ui_backend::run_blocking`] 在**一次性专用线程**内完成，
//! 纯数据结果经 oneshot 回传，外层统一超时。

use std::sync::Arc;

use uiautomation::core::{UIAutomation, UIElement, UITreeWalker};
use uiautomation::patterns::{
    UIExpandCollapsePattern, UIInvokePattern, UIScrollPattern, UISelectionItemPattern,
    UITogglePattern, UIValuePattern,
};
use uiautomation::types::{ControlType, ScrollAmount};

use crate::ui_backend::{click_at_point, run_blocking, scroll_at_point, SnapshotOutput};
use crate::ui_state::{serialize_row, RefEntry, UiState};

/// 从元素提取的纯数据描述（`describe_element` 产物）。
pub(crate) struct ElementInfo {
    pub control_type: String,
    pub name: String,
    pub automation_id: Option<String>,
    pub bbox: Option<[i32; 4]>,
    pub offscreen: bool,
    pub enabled: bool,
    pub pid: u32,
}

/// 提取登记所需的元素属性；关键属性失败（元素已失效等）返回 None。
pub(crate) fn describe_element(element: &UIElement) -> Option<ElementInfo> {
    let control_type = element.get_control_type().ok()?.to_string();
    let name = element.get_name().unwrap_or_default();
    let automation_id = element.get_automation_id().ok().filter(|aid| !aid.is_empty());
    let bbox = element
        .get_bounding_rectangle()
        .ok()
        .map(|rect| [rect.get_left(), rect.get_top(), rect.get_width(), rect.get_height()]);
    let offscreen = element.is_offscreen().unwrap_or(false);
    let enabled = element.is_enabled().unwrap_or(true);
    let pid = element.get_process_id().unwrap_or(0);
    Some(ElementInfo {
        control_type,
        name,
        automation_id,
        bbox,
        offscreen,
        enabled,
        pid,
    })
}

/// 快照过滤：跳过自身进程、离屏（IsOffscreen）、禁用与零尺寸元素。
fn is_snapshot_worthy(info: &ElementInfo, self_pid: u32) -> bool {
    let nonzero_bbox = info
        .bbox
        .map(|[_, _, width, height]| width > 0 && height > 0)
        .unwrap_or(true);
    info.pid != self_pid && !info.offscreen && info.enabled && nonzero_bbox
}

/// 深度优先遍历的共享上下文：固定参数 + 可变累计状态的借用聚合。
struct WalkCtx<'a> {
    walker: &'a UITreeWalker,
    state: &'a UiState,
    window_title: &'a str,
    self_pid: u32,
    budget: &'a mut usize,
    lines: &'a mut Vec<String>,
    truncated: &'a mut bool,
}

/// 深度优先遍历 Control 视图子树：登记 ref 并追加快照行。
///
/// 元素自身被过滤（离屏/禁用/自身进程）时跳过整棵子树；`budget` 耗尽置
/// `truncated` 并停止遍历。`remaining_depth` 为还包括当前元素在内的剩余层数。
fn walk_subtree(
    ctx: &mut WalkCtx<'_>,
    element: &UIElement,
    indent: usize,
    remaining_depth: u32,
) {
    if *ctx.budget == 0 {
        *ctx.truncated = true;
        return;
    }
    let Some(info) =
        describe_element(element).filter(|info| is_snapshot_worthy(info, ctx.self_pid))
    else {
        return;
    };
    let id = ctx.state.register(RefEntry {
        automation_id: info.automation_id.clone(),
        path: None,
        name: info.name.clone(),
        control_type: info.control_type.clone(),
        pid: info.pid,
        window_title: ctx.window_title.to_string(),
        bbox: info.bbox,
    });
    ctx.lines.push(serialize_row(
        indent,
        id,
        &info.control_type,
        &info.name,
        info.automation_id.as_deref(),
        info.bbox,
    ));
    *ctx.budget -= 1;
    if *ctx.budget == 0 {
        *ctx.truncated = true;
        return;
    }
    if remaining_depth <= 1 {
        return;
    }
    let mut next = ctx.walker.get_first_child(element);
    while let Ok(child) = next {
        let sibling = ctx.walker.get_next_sibling(&child);
        walk_subtree(ctx, &child, indent + 1, remaining_depth - 1);
        if *ctx.budget == 0 {
            break;
        }
        next = sibling;
    }
}

/// 在窗口内按登记项重解析元素：先 AutomationId 精确匹配，再 Name+ControlType 组合。
pub(crate) fn resolve_in_window(
    automation: &UIAutomation,
    window: &UIElement,
    entry: &RefEntry,
) -> Option<UIElement> {
    if let Some(aid) = entry.automation_id.as_deref().map(str::to_string) {
        let found = automation
            .create_matcher()
            .from_ref(window)
            .timeout(0)
            .depth(50)
            .filter_fn(Box::new(move |element: &UIElement| {
                Ok(element.get_automation_id().ok().as_deref() == Some(aid.as_str()))
            }))
            .find_first();
        if let Ok(element) = found {
            return Some(element);
        }
    }
    let want_name = entry.name.clone();
    let want_type = entry.control_type.clone();
    automation
        .create_matcher()
        .from_ref(window)
        .timeout(0)
        .depth(50)
        .filter_fn(Box::new(move |element: &UIElement| {
            let name_matches = element.get_name().map(|name| name == want_name).unwrap_or(false);
            let type_matches = element
                .get_control_type()
                .map(|control_type| control_type.to_string() == want_type)
                .unwrap_or(false);
            Ok(name_matches && type_matches)
        }))
        .find_first()
        .ok()
}

/// 按登记项定位顶层窗口：pid + 标题子串优先，标题失配（窗口标题已变化）时回退 pid。
pub(crate) fn locate_window(
    automation: &UIAutomation,
    entry: &RefEntry,
) -> Result<UIElement, String> {
    let want_pid = entry.pid;
    let mut matcher = automation
        .create_matcher()
        .timeout(0)
        .depth(3)
        .control_type(ControlType::Window);
    if want_pid != 0 {
        matcher = matcher.filter_fn(Box::new(move |element: &UIElement| {
            Ok(element.get_process_id().unwrap_or(0) == want_pid)
        }));
    }
    if !entry.window_title.is_empty() {
        matcher = matcher.contains_name(entry.window_title.as_str());
    }
    if let Ok(window) = matcher.find_first() {
        return Ok(window);
    }
    if want_pid != 0 {
        if let Ok(window) = automation
            .create_matcher()
            .timeout(0)
            .depth(3)
            .control_type(ControlType::Window)
            .filter_fn(Box::new(move |element: &UIElement| {
                Ok(element.get_process_id().unwrap_or(0) == want_pid)
            }))
            .find_first()
        {
            return Ok(window);
        }
    }
    Err(stale_message(entry))
}

/// stale 诊断文案：引导模型重新快照而非盲目重试。
pub(crate) fn stale_message(entry: &RefEntry) -> String {
    let aid = entry
        .automation_id
        .clone()
        .unwrap_or_else(|| "-".to_string());
    format!(
        "ref is stale: element (AutomationId='{aid}', Name='{}') no longer matches. The UI may have changed — call UiSnapshot again and use the new refs.",
        entry.name
    )
}

/// 单次快照：初始化 UIA（专用线程内）→ 定位目标 → 遍历 Control 视图。
pub(crate) async fn snapshot(
    state: &Arc<UiState>,
    window_title: Option<String>,
    max_depth: u32,
    max_elements: usize,
) -> Result<SnapshotOutput, String> {
    let state = Arc::clone(state);
    run_blocking(move || snapshot_once(&state, window_title, max_depth, max_elements)).await
}

/// 快照同步部分（专用线程内执行）。
///
/// `window_title` 为 None 时枚举桌面全部顶层窗口；Some 时按标题子串定位单窗口。
fn snapshot_once(
    state: &Arc<UiState>,
    window_title: Option<String>,
    max_depth: u32,
    max_elements: usize,
) -> Result<SnapshotOutput, String> {
    let automation =
        UIAutomation::new().map_err(|e| format!("Failed to initialize UI Automation: {e}"))?;
    let walker = automation
        .get_control_view_walker()
        .map_err(|e| format!("Failed to create UIA tree walker: {e}"))?;
    let self_pid = std::process::id();
    let mut lines = Vec::new();
    let mut truncated = false;
    let mut budget = max_elements;

    match window_title {
        Some(title) => {
            let window = automation
                .create_matcher()
                .timeout(0)
                .depth(3)
                .control_type(ControlType::Window)
                .contains_name(title.as_str())
                .find_first()
                .map_err(|_| {
                    format!(
                        "No window found with title containing '{title}'. Open the target app first, or use target 'desktop' to list all windows."
                    )
                })?;
            let actual_title = window.get_name().unwrap_or(title);
            let mut ctx = WalkCtx {
                walker: &walker,
                state,
                window_title: &actual_title,
                self_pid,
                budget: &mut budget,
                lines: &mut lines,
                truncated: &mut truncated,
            };
            walk_subtree(&mut ctx, &window, 0, max_depth);
        }
        None => {
            let root = automation
                .get_root_element()
                .map_err(|e| format!("Failed to get UIA desktop root: {e}"))?;
            let mut next = walker.get_first_child(&root);
            while let Ok(window) = next {
                let sibling = walker.get_next_sibling(&window);
                let title = window.get_name().unwrap_or_default();
                let mut ctx = WalkCtx {
                    walker: &walker,
                    state,
                    window_title: &title,
                    self_pid,
                    budget: &mut budget,
                    lines: &mut lines,
                    truncated: &mut truncated,
                };
                walk_subtree(&mut ctx, &window, 0, max_depth);
                if budget == 0 {
                    break;
                }
                next = sibling;
            }
        }
    }

    if lines.is_empty() {
        // UIPI：普通权限进程枚举管理员提升窗口会静默得到空树 —— 给出可诊断文案。
        return Ok(SnapshotOutput {
            lines,
            truncated: false,
            note: Some(
                "UIA tree is empty. If the target app runs as administrator, UIPI silently blocks enumeration from a non-elevated process — ask the user to restart ava as administrator, or fall back to the `computer` tool (screenshot + coordinates)."
                    .to_string(),
            ),
        });
    }
    Ok(SnapshotOutput {
        lines,
        truncated,
        note: None,
    })
}

/// 单次动作：定位窗口 → 重解析元素 → pattern 调用（缺 pattern 时坐标兜底）。
pub(crate) async fn action(
    state: &Arc<UiState>,
    action: &str,
    ref_id: u32,
    value: Option<String>,
    direction: Option<String>,
) -> Result<(String, String), String> {
    let state = Arc::clone(state);
    let action = action.to_string();
    run_blocking(move || perform_once(&state, &action, ref_id, value, direction)).await
}

/// 动作同步部分（专用线程内执行）：返回 (pattern 名, resolved 途径)。
fn perform_once(
    state: &Arc<UiState>,
    action: &str,
    ref_id: u32,
    value: Option<String>,
    direction: Option<String>,
) -> Result<(String, String), String> {
    let Some(entry) = state.entry(ref_id) else {
        return Err(format!(
            "UiAction: unknown ref {ref_id}; call UiSnapshot first and use a ref from its output."
        ));
    };
    let automation =
        UIAutomation::new().map_err(|e| format!("Failed to initialize UI Automation: {e}"))?;
    let window = locate_window(&automation, &entry)?;
    let element = resolve_in_window(&automation, &window, &entry).ok_or_else(|| stale_message(&entry))?;
    perform_action(&element, action, value.as_deref(), direction.as_deref())
}

/// 执行动作并返回 (pattern 名, resolved 途径)。
fn perform_action(
    element: &UIElement,
    action: &str,
    value: Option<&str>,
    direction: Option<&str>,
) -> Result<(String, String), String> {
    match action {
        "click" => {
            if let Ok(pattern) = element.get_pattern::<UIInvokePattern>() {
                pattern
                    .invoke()
                    .map_err(|e| format!("Invoke failed: {e}"))?;
                Ok(("Invoke".into(), "pattern".into()))
            } else {
                let (x, y) = element_center(element)?;
                click_at_point(x, y)?;
                Ok(("MouseClick".into(), "enigo-fallback".into()))
            }
        }
        "set_value" => {
            let pattern = element.get_pattern::<UIValuePattern>().map_err(|_| {
                "Element does not support the Value pattern; focus it and use the `computer` type action instead.".to_string()
            })?;
            pattern
                .set_value(value.unwrap_or_default())
                .map_err(|e| format!("SetValue failed: {e}"))?;
            Ok(("Value".into(), "pattern".into()))
        }
        "toggle" => {
            let pattern = element
                .get_pattern::<UITogglePattern>()
                .map_err(|_| "Element does not support the Toggle pattern.".to_string())?;
            pattern.toggle().map_err(|e| format!("Toggle failed: {e}"))?;
            Ok(("Toggle".into(), "pattern".into()))
        }
        "expand" => {
            let pattern = element
                .get_pattern::<UIExpandCollapsePattern>()
                .map_err(|_| "Element does not support the ExpandCollapse pattern.".to_string())?;
            pattern.expand().map_err(|e| format!("Expand failed: {e}"))?;
            Ok(("ExpandCollapse".into(), "pattern".into()))
        }
        "collapse" => {
            let pattern = element
                .get_pattern::<UIExpandCollapsePattern>()
                .map_err(|_| "Element does not support the ExpandCollapse pattern.".to_string())?;
            pattern
                .collapse()
                .map_err(|e| format!("Collapse failed: {e}"))?;
            Ok(("ExpandCollapse".into(), "pattern".into()))
        }
        "select" => {
            let pattern = element
                .get_pattern::<UISelectionItemPattern>()
                .map_err(|_| "Element does not support the SelectionItem pattern.".to_string())?;
            pattern.select().map_err(|e| format!("Select failed: {e}"))?;
            Ok(("SelectionItem".into(), "pattern".into()))
        }
        "scroll" => {
            let up = direction == Some("up");
            if let Ok(pattern) = element.get_pattern::<UIScrollPattern>() {
                let vertical = if up {
                    ScrollAmount::SmallDecrement
                } else {
                    ScrollAmount::SmallIncrement
                };
                pattern
                    .scroll(ScrollAmount::NoAmount, vertical)
                    .map_err(|e| format!("Scroll failed: {e}"))?;
                Ok(("Scroll".into(), "pattern".into()))
            } else {
                let (x, y) = element_center(element)?;
                scroll_at_point(x, y, up)?;
                Ok(("MouseWheel".into(), "enigo-fallback".into()))
            }
        }
        "focus" => {
            element
                .set_focus()
                .map_err(|e| format!("SetFocus failed: {e}"))?;
            Ok(("SetFocus".into(), "pattern".into()))
        }
        other => Err(format!(
            "UiAction: unknown action '{other}' (expected click/set_value/toggle/expand/collapse/select/scroll/focus)"
        )),
    }
}

/// 元素中心物理像素坐标（enigo 兜底输入用）。
fn element_center(element: &UIElement) -> Result<(i32, i32), String> {
    let rect = element
        .get_bounding_rectangle()
        .map_err(|_| "Element has no bounding rectangle for coordinate fallback".to_string())?;
    let x = rect.get_left() + rect.get_width() / 2;
    let y = rect.get_top() + rect.get_height() / 2;
    Ok((x, y))
}

#[cfg(test)]
#[path = "uia_worker_tests.rs"]
mod tests;
