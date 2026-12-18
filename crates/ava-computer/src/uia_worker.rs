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
use uiautomation::types::{ControlType, ExpandCollapseState, Handle, ScrollAmount};

use crate::app_discovery;
use crate::ui_backend::{
    click_at_point, run_blocking, scroll_at_point, ActionOutcome, SnapshotOutput, SnapshotTarget,
};
use crate::ui_state::{serialize_row, RefEntry, UiState};

/// 展开菜单后等待浮层完成布局的时长（ADR-013 D4）。
const MENU_SETTLE_DELAY: std::time::Duration = std::time::Duration::from_millis(250);

/// 收起菜单后等待浮层消失的时长（ADR-013 D5）。
const MENU_COLLAPSE_DELAY: std::time::Duration = std::time::Duration::from_millis(120);

/// 搜索 `MenuBar` 时访问的元素上限（防御超大/异常树）。
const MENU_SCAN_LIMIT: usize = 400;

/// 搜索 `MenuBar` 时的最大下探深度——菜单栏都靠近窗口根。
const MENU_SCAN_DEPTH: u32 = 12;
/// 展开菜单后用跨子树搜索浮层子项的最大深度。
///
/// 浮层链路为 `Popup → MenuFlyout → MenuItem`，深度较浅；给 12 足够覆盖
/// 嵌套子菜单，同时避免在异常树上做无界搜索。
const MENU_FIND_DEPTH: u32 = 12;

/// 从元素提取的纯数据描述（`describe_element` 产物）。
pub(crate) struct ElementInfo {
    pub control_type: String,
    pub name: String,
    pub automation_id: Option<String>,
    /// UIA RuntimeId（桌面内唯一，重解析首选依据）。
    pub runtime_id: Option<Vec<i32>>,
    pub bbox: Option<[i32; 4]>,
    pub offscreen: bool,
    pub enabled: bool,
    pub pid: u32,
}

/// 提取登记所需的元素属性；关键属性失败（元素已失效等）返回 None。
pub(crate) fn describe_element(element: &UIElement) -> Option<ElementInfo> {
    let control_type = element.get_control_type().ok()?.to_string();
    let name = element.get_name().unwrap_or_default();
    let automation_id = element
        .get_automation_id()
        .ok()
        .filter(|aid| !aid.is_empty());
    let runtime_id = element.get_runtime_id().ok().filter(|id| !id.is_empty());
    let bbox = element.get_bounding_rectangle().ok().map(|rect| {
        [
            rect.get_left(),
            rect.get_top(),
            rect.get_width(),
            rect.get_height(),
        ]
    });
    let offscreen = element.is_offscreen().unwrap_or(false);
    let enabled = element.is_enabled().unwrap_or(true);
    let pid = element.get_process_id().unwrap_or(0);
    Some(ElementInfo {
        control_type,
        name,
        automation_id,
        runtime_id,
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
    /// 当前遍历窗口的 HWND（登记到 `RefEntry`，供动作时优先按句柄定位）。
    hwnd: Option<isize>,
    self_pid: u32,
    budget: &'a mut usize,
    lines: &'a mut Vec<String>,
    truncated: &'a mut bool,
    /// 本次快照已登记元素的键（ADR-013 D3）：菜单分批展开时会重复遍历同一棵树，
    /// 已出现过的元素不再输出行、不再登记 ref、不再消耗预算，但仍继续递归其子树
    /// —— 新一轮展开新增的菜单项挂在已登记的 popup 节点之下。
    seen: &'a mut std::collections::HashSet<String>,
}

/// 元素去重键（ADR-013 D3）：RuntimeId 优先；缺失时用属性复合键。
fn element_key(info: &ElementInfo) -> String {
    if let Some(runtime_id) = info.runtime_id.as_deref().filter(|id| !id.is_empty()) {
        let joined: Vec<String> = runtime_id.iter().map(ToString::to_string).collect();
        return format!("rid:{}", joined.join("/"));
    }
    format!(
        "attr:{}|{}|{}|{}",
        info.control_type,
        info.name,
        info.automation_id.as_deref().unwrap_or_default(),
        info.bbox
            .map(|[x, y, w, h]| format!("{x},{y},{w},{h}"))
            .unwrap_or_default()
    )
}

/// 深度优先遍历 Control 视图子树：登记 ref 并追加快照行。
///
/// 元素自身被过滤（离屏/禁用/自身进程）时跳过整棵子树；`budget` 耗尽置
/// `truncated` 并停止遍历。`remaining_depth` 为还包括当前元素在内的剩余层数。
///
/// 已在本快照登记过的元素（`ctx.seen` 命中）不再输出行、不再登记 ref，但**继续
/// 递归子树**（ADR-013 D3）：菜单分批展开时同一个 popup 节点会被反复遍历，而新
/// 增的 `MenuItem` 正挂在它下面。
fn walk_subtree(ctx: &mut WalkCtx<'_>, element: &UIElement, indent: usize, remaining_depth: u32) {
    if *ctx.budget == 0 {
        *ctx.truncated = true;
        return;
    }
    let Some(info) =
        describe_element(element).filter(|info| is_snapshot_worthy(info, ctx.self_pid))
    else {
        return;
    };
    if !ctx.seen.insert(element_key(&info)) {
        if remaining_depth <= 1 {
            return;
        }
        let mut child = ctx.walker.get_first_child(element);
        while let Ok(item) = child {
            let sibling = ctx.walker.get_next_sibling(&item);
            walk_subtree(ctx, &item, indent + 1, remaining_depth - 1);
            if *ctx.budget == 0 {
                break;
            }
            child = sibling;
        }
        return;
    }
    let id = ctx.state.register(RefEntry {
        runtime_id: info.runtime_id.clone(),
        automation_id: info.automation_id.clone(),
        path: None,
        name: info.name.clone(),
        control_type: info.control_type.clone(),
        pid: info.pid,
        hwnd: ctx.hwnd,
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

/// 判断「窗口根元素本身」是否就是登记项指向的元素。
///
/// matcher 的 `from_ref` 只遍历后代、不含根自身，所以快照里指向顶层窗口
/// （如 `Window '记事本'`）的 ref 进 matcher 必然落空、被误判 stale。
/// 只认 RuntimeId 精确相等：子元素也可能与窗口同名同类型（且同样带窗口 HWND），
/// 用 Name+ControlType 兜底会把动作打到窗口上，宁可不命中也不误触。
fn root_matches(entry: &RefEntry, root_runtime_id: Option<&[i32]>) -> bool {
    match entry.runtime_id.as_deref() {
        Some(want) => root_runtime_id == Some(want),
        None => false,
    }
}

/// 在窗口内按登记项重解析元素（ADR-009 D1）。
///
/// 优先级：窗口根自身 → UIA RuntimeId（桌面内唯一，最可靠）→ AutomationId →
/// Name+ControlType。RuntimeId 命中即返回，避免「AutomationId 不唯一」导致的误触
/// （如对话框里 `AutomationId=1` 的按钮与列表项冲突）。
pub(crate) fn resolve_in_window(
    automation: &UIAutomation,
    window: &UIElement,
    entry: &RefEntry,
) -> Option<UIElement> {
    if root_matches(entry, window.get_runtime_id().ok().as_deref()) {
        return Some(window.clone());
    }
    if let Some(want) = entry.runtime_id.as_deref() {
        let want = want.to_vec();
        let found = automation
            .create_matcher()
            .from_ref(window)
            .timeout(0)
            .depth(50)
            .filter_fn(Box::new(move |element: &UIElement| {
                Ok(element.get_runtime_id().ok().as_deref() == Some(want.as_slice()))
            }))
            .find_first();
        if let Ok(element) = found {
            return Some(element);
        }
    }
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
            let name_matches = element
                .get_name()
                .map(|name| name == want_name)
                .unwrap_or(false);
            let type_matches = element
                .get_control_type()
                .map(|control_type| control_type.to_string() == want_type)
                .unwrap_or(false);
            Ok(name_matches && type_matches)
        }))
        .find_first()
        .ok()
}

/// 窗口内解析失败后的兜底：按 RuntimeId 在桌面范围内重解析。
///
/// 菜单 flyout、模态对话框等弹层通常是独立顶层窗口（独立 HWND），不是快照目标
/// 窗口的后代，从窗口出发的 matcher 必然找不到它们。RuntimeId 桌面内唯一，
/// 因此整桌面搜索是安全兜底；再用 PID 复核，避免跨进程误命中。
pub(crate) fn resolve_on_desktop(automation: &UIAutomation, entry: &RefEntry) -> Option<UIElement> {
    let want = entry.runtime_id.clone()?;
    let want_pid = entry.pid;
    let root = automation.get_root_element().ok()?;
    automation
        .create_matcher()
        .from_ref(&root)
        .timeout(0)
        .depth(50)
        .filter_fn(Box::new(move |element: &UIElement| {
            if element.get_runtime_id().ok().as_deref() != Some(want.as_slice()) {
                return Ok(false);
            }
            Ok(want_pid == 0 || element.get_process_id().unwrap_or(0) == want_pid)
        }))
        .find_first()
        .ok()
}

/// 按登记项定位顶层窗口（ADR-009 D6）。
///
/// 优先用快照时记录的 HWND（`ElementFromHandle`）——窗口标题会随内容变化
/// （`无标题 - Notepad` → `*Ava CUA 测试 2026 - Notepad`），按标题匹配必然 stale。
/// HWND 不可用或已失效时回退 pid + 标题子串，最后回退纯 pid。
pub(crate) fn locate_window(
    automation: &UIAutomation,
    entry: &RefEntry,
) -> Result<UIElement, String> {
    if let Some(hwnd) = entry.hwnd {
        if let Ok(window) = automation.element_from_handle(Handle::from(hwnd)) {
            return Ok(window);
        }
    }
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
    let runtime = entry
        .runtime_id
        .as_ref()
        .map(|id| id.iter().map(i32::to_string).collect::<Vec<_>>().join("/"))
        .unwrap_or_else(|| "-".to_string());
    format!(
        "ref is stale: element (RuntimeId='{runtime}', AutomationId='{aid}', Name='{}') no longer matches. The UI may have changed — call UiSnapshot again and use the new refs.",
        entry.name
    )
}

/// 单次快照：初始化 UIA（专用线程内）→ 定位目标 → 遍历 Control 视图。
pub(crate) async fn snapshot(
    state: &Arc<UiState>,
    target: SnapshotTarget,
    max_depth: u32,
    max_elements: usize,
    expand_menus_flag: bool,
) -> Result<SnapshotOutput, String> {
    let state = Arc::clone(state);
    run_blocking(move || snapshot_once(&state, target, max_depth, max_elements, expand_menus_flag))
        .await
}

/// 快照同步部分（专用线程内执行）。
///
/// `Desktop` 枚举桌面全部顶层窗口；`WindowTitle` 按标题子串定位单窗口；
/// `AppId` 覆盖该应用的全部可见顶层窗口。
fn snapshot_once(
    state: &Arc<UiState>,
    target: SnapshotTarget,
    max_depth: u32,
    max_elements: usize,
    expand_menus_flag: bool,
) -> Result<SnapshotOutput, String> {
    let self_pid = std::process::id();
    // 先解析 app 窗口（Win32 枚举）；无匹配时无需初始化 UIA 即返回带指引的错误。
    let app_windows = match &target {
        SnapshotTarget::AppId(app_id) => {
            Some(crate::app_discovery::resolve_app_windows(app_id, self_pid)?)
        }
        _ => None,
    };
    let automation =
        UIAutomation::new().map_err(|e| format!("Failed to initialize UI Automation: {e}"))?;
    let walker = automation
        .get_control_view_walker()
        .map_err(|e| format!("Failed to create UIA tree walker: {e}"))?;
    // 新快照：清空旧登记表并分配快照 ID（ADR-009 D1/D2），旧 ref 立即失效。
    let snapshot_id = state.begin_snapshot();
    let mut lines = Vec::new();
    let mut truncated = false;
    let mut budget = max_elements;
    // 跨窗口共享的去重集合（ADR-013 D3）：同一元素在多轮菜单遍历中只登记一次。
    let mut seen = std::collections::HashSet::new();

    match target {
        SnapshotTarget::WindowTitle(title) => {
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
            let hwnd = window
                .get_native_window_handle()
                .ok()
                .map(std::convert::Into::into);
            let mut ctx = WalkCtx {
                walker: &walker,
                state,
                window_title: &actual_title,
                hwnd,
                self_pid,
                budget: &mut budget,
                lines: &mut lines,
                truncated: &mut truncated,
                seen: &mut seen,
            };
            if expand_menus_flag {
                snapshot_with_menus(&mut ctx, &automation, &walker, &window, max_depth);
            } else {
                walk_subtree(&mut ctx, &window, 0, max_depth);
            }
        }
        SnapshotTarget::AppId(_) => {
            for window in app_windows.unwrap_or_default() {
                if budget == 0 {
                    truncated = true;
                    break;
                }
                // UWP 穿透（ADR-011）：宿主窗口的内容在独立的 CoreWindow 子窗口里，
                // 直接遍历宿主 Window 只能拿到标题栏与空 Pane。
                let walk_root = if app_discovery::is_uwp_host(&window) {
                    match app_discovery::find_uwp_core_window(window.hwnd) {
                        Some(core) => core,
                        None => {
                            // 穿透失败：明确声明能力边界，不返回空树（空树会让模型
                            // 误以为应用没有控件，浪费多轮快照）。
                            return Err(format!(
                                "UWP app content is not exposed to UIA through the ApplicationFrameHost boundary (window '{}'). Use coordinate-based actions via the 'computer' tool (screenshot + left_click) instead.",
                                window.title
                            ));
                        }
                    }
                } else {
                    window.hwnd
                };
                let element = match automation.element_from_handle(Handle::from(walk_root)) {
                    Ok(element) => element,
                    // 窗口在枚举后关闭：跳过而非整体失败。
                    Err(_) => continue,
                };
                let mut ctx = WalkCtx {
                    walker: &walker,
                    state,
                    window_title: &window.title,
                    hwnd: Some(window.hwnd),
                    self_pid,
                    budget: &mut budget,
                    lines: &mut lines,
                    truncated: &mut truncated,
                    seen: &mut seen,
                };
                // 菜单展开（ADR-013）：必须逐个展开、每次从**窗口根**重遍历，
                // 且全程在同一次 UIA 线程调用内完成（跨调用会读到已关闭的浮层）。
                if expand_menus_flag {
                    snapshot_with_menus(&mut ctx, &automation, &walker, &element, max_depth);
                } else {
                    walk_subtree(&mut ctx, &element, 0, max_depth);
                }
            }
        }
        SnapshotTarget::Desktop => {
            let root = automation
                .get_root_element()
                .map_err(|e| format!("Failed to get UIA desktop root: {e}"))?;
            let mut next = walker.get_first_child(&root);
            while let Ok(window) = next {
                let sibling = walker.get_next_sibling(&window);
                let title = window.get_name().unwrap_or_default();
                let hwnd = window
                    .get_native_window_handle()
                    .ok()
                    .map(std::convert::Into::into);
                let mut ctx = WalkCtx {
                    walker: &walker,
                    state,
                    window_title: &title,
                    hwnd,
                    self_pid,
                    budget: &mut budget,
                    lines: &mut lines,
                    truncated: &mut truncated,
                    seen: &mut seen,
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
            snapshot_id,
            note: Some(
                "UIA tree is empty. If the target app runs as administrator, UIPI silently blocks enumeration from a non-elevated process — ask the user to restart ava as administrator, or fall back to the `computer` tool (screenshot + coordinates)."
                    .to_string(),
            ),
        });
    }
    Ok(SnapshotOutput {
        lines,
        truncated,
        snapshot_id,
        note: None,
    })
}

/// 带菜单展开的快照（ADR-013）。
///
/// 算法：先遍历一次基线树（菜单全收起）→ 收集窗口内全部 `MenuBar` 的直接子
/// `MenuItem` → **逐个**展开，每轮从**窗口根**重新遍历一遍（`ctx.seen` 去重，
/// 只新增该菜单的浮层内容）→ 收起 → 下一个。
///
/// 关键点（均由 2026-12-17 实测确证，见 ADR-013 背景）：
/// - 一次展开多个菜单会互相顶掉，只剩最后一个的内容，故必须逐个展开；
/// - 展开后的 `MenuFlyout` 挂在窗口根的 `Popup → MenuFlyout → MenuItem` 链上，
///   不在 `MenuItem` 自身子树里，故必须从窗口根遍历。
fn snapshot_with_menus(
    ctx: &mut WalkCtx<'_>,
    automation: &UIAutomation,
    walker: &UITreeWalker,
    window: &UIElement,
    max_depth: u32,
) {
    walk_subtree(ctx, window, 0, max_depth);
    if *ctx.budget == 0 {
        return;
    }
    let menus = collect_menu_items(walker, window);
    for item in menus {
        if *ctx.budget == 0 {
            *ctx.truncated = true;
            return;
        }
        let Ok(pattern) = item.get_pattern::<UIExpandCollapsePattern>() else {
            continue;
        };
        if pattern.expand().is_err() {
            continue;
        }
        // 浮层布局需要时间；不等待时偶发只读到部分菜单项（ADR-013 D4）。
        std::thread::sleep(MENU_SETTLE_DELAY);
        append_expanded_menu_items(ctx, automation, window);
        let _ = pattern.collapse();
        std::thread::sleep(MENU_COLLAPSE_DELAY);
    }
}

/// 把当前展开菜单的浮层子项追加进快照（ADR-013 D2）。
///
/// 必须用 `find_all`（UIA 跨子树搜索）而非 `ControlViewWalker`：实测
/// WinUI 的 `MenuFlyout` 位于独立的 popup HWND，`TreeWalker` 到
/// `主机弹出窗口 → Pane` 就断了（只能拿到一个空 Pane），而跨子树搜索能
/// 穿透该边界拿到全部 `MenuItem`。
fn append_expanded_menu_items(
    ctx: &mut WalkCtx<'_>,
    automation: &UIAutomation,
    window: &UIElement,
) {
    let items = automation
        .create_matcher()
        .from_ref(window)
        .control_type(ControlType::MenuItem)
        .depth(MENU_FIND_DEPTH)
        .timeout(0)
        .find_all()
        .unwrap_or_default();
    for element in items {
        if *ctx.budget == 0 {
            *ctx.truncated = true;
            return;
        }
        let Some(info) =
            describe_element(&element).filter(|info| is_snapshot_worthy(info, ctx.self_pid))
        else {
            continue;
        };
        // 跨轮去重（D3）：菜单栏项在基线遍历时已登记，此处只追加新出现的子项。
        if !ctx.seen.insert(element_key(&info)) {
            continue;
        }
        let id = ctx.state.register(RefEntry {
            runtime_id: info.runtime_id.clone(),
            automation_id: info.automation_id.clone(),
            path: None,
            name: info.name.clone(),
            control_type: info.control_type.clone(),
            pid: info.pid,
            hwnd: ctx.hwnd,
            window_title: ctx.window_title.to_string(),
            bbox: info.bbox,
        });
        // 浮层是菜单栏的下级，统一挂在缩进 1 层，表示「属于本窗口的菜单项」。
        ctx.lines.push(serialize_row(
            1,
            id,
            &info.control_type,
            &info.name,
            info.automation_id.as_deref(),
            info.bbox,
        ));
        *ctx.budget -= 1;
    }
}

/// 收集窗口内所有 `MenuBar` 的直接子 `MenuItem`（不展开，仅收集）。
fn collect_menu_items(walker: &UITreeWalker, window: &UIElement) -> Vec<UIElement> {
    let mut items = Vec::new();
    // 广度优先找 MenuBar（限深，避免在超大树上无界展开）。
    let mut queue = vec![(window.clone(), 0u32)];
    let mut visited = 0usize;
    while let Some((element, depth)) = queue.pop() {
        visited += 1;
        if visited > MENU_SCAN_LIMIT || depth > MENU_SCAN_DEPTH {
            break;
        }
        let is_menu_bar = element
            .get_control_type()
            .map(|control_type| control_type == ControlType::MenuBar)
            .unwrap_or(false);
        if is_menu_bar {
            let mut child = walker.get_first_child(&element);
            while let Ok(item) = child {
                let sibling = walker.get_next_sibling(&item);
                items.push(item);
                child = sibling;
            }
            continue;
        }
        let mut child = walker.get_first_child(&element);
        while let Ok(item) = child {
            let sibling = walker.get_next_sibling(&item);
            queue.push((item, depth + 1));
            child = sibling;
        }
    }
    items
}

/// 单次动作：定位窗口 → 重解析元素 → pattern 调用（缺 pattern 时坐标兜底）。
pub(crate) async fn action(
    state: &Arc<UiState>,
    action: &str,
    ref_id: u32,
    value: Option<String>,
    direction: Option<String>,
) -> Result<ActionOutcome, String> {
    let state = Arc::clone(state);
    let action = action.to_string();
    run_blocking(move || perform_once(&state, &action, ref_id, value, direction)).await
}

/// 动作同步部分（专用线程内执行）：返回 pattern 名、解析途径与状态验证结论。
fn perform_once(
    state: &Arc<UiState>,
    action: &str,
    ref_id: u32,
    value: Option<String>,
    direction: Option<String>,
) -> Result<ActionOutcome, String> {
    let Some(entry) = state.entry(ref_id) else {
        return Err(format!(
            "UiAction: unknown ref {ref_id}; call UiSnapshot first and use a ref from its output."
        ));
    };
    let automation =
        UIAutomation::new().map_err(|e| format!("Failed to initialize UI Automation: {e}"))?;
    let window = locate_window(&automation, &entry)?;
    let element = match resolve_in_window(&automation, &window, &entry) {
        Some(element) => element,
        None => resolve_on_desktop(&automation, &entry).ok_or_else(|| stale_message(&entry))?,
    };
    perform_action(&element, action, value.as_deref(), direction.as_deref())
}

/// 动作已做后置状态校验且通过。
fn verified_outcome(pattern: &str) -> ActionOutcome {
    ActionOutcome {
        pattern: pattern.into(),
        resolved: "pattern".into(),
        verified: true,
        note: None,
    }
}

/// 动作调用成功但未做后置校验（或校验未通过）：提示模型重新快照确认（P2-1）。
fn unverified_outcome(pattern: &str, resolved: &str, note: &str) -> ActionOutcome {
    ActionOutcome {
        pattern: pattern.into(),
        resolved: resolved.into(),
        verified: false,
        note: Some(note.into()),
    }
}

/// 执行动作并返回 pattern 名、解析途径与状态验证结论。
///
/// `verified` 只在动作后确实读到元素新状态且符合预期时为真（set_value 读回值、
/// toggle/expand/collapse 状态变化、select 选中态、focus 焦点态）；Invoke、鼠标
/// 兜底与 scroll 是异步投递，无法立即确认，固定返回 `verified=false` + 提示。
fn perform_action(
    element: &UIElement,
    action: &str,
    value: Option<&str>,
    direction: Option<&str>,
) -> Result<ActionOutcome, String> {
    match action {
        "click" => {
            if let Ok(pattern) = element.get_pattern::<UIInvokePattern>() {
                pattern
                    .invoke()
                    .map_err(|e| format!("Invoke failed: {e}"))?;
                Ok(unverified_outcome(
                    "Invoke",
                    "pattern",
                    "Invoke is asynchronous; call UiSnapshot to confirm the UI changed.",
                ))
            } else {
                let (x, y) = element_center(element)?;
                click_at_point(x, y)?;
                Ok(unverified_outcome(
                    "MouseClick",
                    "enigo-fallback",
                    "Synthesized mouse input is asynchronous; call UiSnapshot to confirm the UI \
                     changed.",
                ))
            }
        }
        "set_value" => {
            let pattern = element.get_pattern::<UIValuePattern>().map_err(|_| {
                "Element does not support the Value pattern; focus it and use the `computer` type action instead.".to_string()
            })?;
            let wanted = value.unwrap_or_default();
            pattern
                .set_value(wanted)
                .map_err(|e| format!("SetValue failed: {e}"))?;
            let applied = pattern.get_value().map(|actual| actual == wanted).unwrap_or(false);
            if applied {
                Ok(verified_outcome("Value"))
            } else {
                Ok(unverified_outcome(
                    "Value",
                    "pattern",
                    "Value read-back did not match the requested text; call UiSnapshot to confirm \
                     the UI changed.",
                ))
            }
        }
        "toggle" => {
            let pattern = element
                .get_pattern::<UITogglePattern>()
                .map_err(|_| "Element does not support the Toggle pattern.".to_string())?;
            let before = pattern.get_toggle_state().ok();
            pattern.toggle().map_err(|e| format!("Toggle failed: {e}"))?;
            let after = pattern.get_toggle_state().ok();
            if matches!((before, after), (Some(before), Some(after)) if before != after) {
                Ok(verified_outcome("Toggle"))
            } else {
                Ok(unverified_outcome(
                    "Toggle",
                    "pattern",
                    "Toggle state did not change as expected; call UiSnapshot to confirm the UI \
                     changed.",
                ))
            }
        }
        "expand" => {
            let pattern = element
                .get_pattern::<UIExpandCollapsePattern>()
                .map_err(|_| "Element does not support the ExpandCollapse pattern.".to_string())?;
            pattern.expand().map_err(|e| format!("Expand failed: {e}"))?;
            let state = pattern.get_state().ok();
            if matches!(
                state,
                Some(ExpandCollapseState::Expanded | ExpandCollapseState::PartiallyExpanded)
            ) {
                Ok(verified_outcome("ExpandCollapse"))
            } else {
                Ok(unverified_outcome(
                    "ExpandCollapse",
                    "pattern",
                    "Element did not report an expanded state after expand; call UiSnapshot to \
                     confirm the UI changed.",
                ))
            }
        }
        "collapse" => {
            let pattern = element
                .get_pattern::<UIExpandCollapsePattern>()
                .map_err(|_| "Element does not support the ExpandCollapse pattern.".to_string())?;
            pattern
                .collapse()
                .map_err(|e| format!("Collapse failed: {e}"))?;
            let state = pattern.get_state().ok();
            if matches!(
                state,
                Some(ExpandCollapseState::Collapsed | ExpandCollapseState::LeafNode)
            ) {
                Ok(verified_outcome("ExpandCollapse"))
            } else {
                Ok(unverified_outcome(
                    "ExpandCollapse",
                    "pattern",
                    "Element did not report a collapsed state after collapse; call UiSnapshot to \
                     confirm the UI changed.",
                ))
            }
        }
        "select" => {
            let pattern = element
                .get_pattern::<UISelectionItemPattern>()
                .map_err(|_| "Element does not support the SelectionItem pattern.".to_string())?;
            pattern.select().map_err(|e| format!("Select failed: {e}"))?;
            if pattern.is_selected().unwrap_or(false) {
                Ok(verified_outcome("SelectionItem"))
            } else {
                Ok(unverified_outcome(
                    "SelectionItem",
                    "pattern",
                    "Element did not report itself as selected after select; call UiSnapshot to \
                     confirm the UI changed.",
                ))
            }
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
                Ok(unverified_outcome(
                    "Scroll",
                    "pattern",
                    "Scroll amount was not verified; call UiSnapshot to confirm the UI changed.",
                ))
            } else {
                let (x, y) = element_center(element)?;
                scroll_at_point(x, y, up)?;
                Ok(unverified_outcome(
                    "MouseWheel",
                    "enigo-fallback",
                    "Scroll amount was not verified; call UiSnapshot to confirm the UI changed.",
                ))
            }
        }
        "focus" => {
            element
                .set_focus()
                .map_err(|e| format!("SetFocus failed: {e}"))?;
            if element.has_keyboard_focus().unwrap_or(false) {
                Ok(verified_outcome("SetFocus"))
            } else {
                Ok(unverified_outcome(
                    "SetFocus",
                    "pattern",
                    "Element did not report keyboard focus after SetFocus; call UiSnapshot to \
                     confirm the UI changed.",
                ))
            }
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
