//! macOS AX（Accessibility）语义化观测后端（ADR-008 M2）。
//!
//! 与 Windows [`crate::uia_worker`] 行为同构：`snapshot` 遍历 AX 树产出带 ref
//! 的文本快照，元素以纯数据登记进 [`crate::ui_state::UiState`]（ADR-009），供
//! `UiAction` 重解析（M3）。平台差异（D3/D4）：
//! - 无 RuntimeId：重解析主路径为 [`RefEntry::path`] 子索引链（窗口根 → 逐层子
//!   索引）；菜单栏项 `window_title` 为空，表示从 app 的 `AXMenuBar` 起重解析，
//!   且其 path 首元素为 [`MENUBAR_PATH_SENTINEL`]（与窗口子树隔离 seen 键空间）；
//! - 定位粒度为 pid：`AXUIElementCreateApplication(pid)` → `AXWindows` 数组；
//! - `hwnd` 承载 `CGWindowID`（经标题与 CGWindowList 窗口匹配，供窗口级截图），
//!   AX 定位不使用它；
//! - 权限门禁：`AXIsProcessTrusted` 不通过时直接报错引导授权（D4，不弹窗）。
//!
//! 菜单说明：AX 菜单栏常驻 app 元素（`AXMenuBar`），静态遍历即可读出菜单项，
//! 无需 UIA 式的「展开再收起」；`expand_menus` 参数在 macOS 下忽略。

use std::collections::HashSet;
use std::sync::Arc;

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::string::{CFString, CFStringRef};

use crate::app_discovery::AppWindow;
use crate::blocking::run_blocking;
use crate::ui_backend::{ActionOutcome, SnapshotOutput, SnapshotTarget};
use crate::ui_state::{serialize_row, RefEntry, UiState};

/// AX 消息超时（秒）：单个属性调用最长等待，防止忙应用拖死快照线程。
const AX_MESSAGING_TIMEOUT: f64 = 2.0;

/// `AXChildren` 分批读取的批大小（dsh 备忘：分批读，避免大列表一次拷贝）。
const CHILDREN_BATCH: isize = 64;

/// 属性名常量（AXAttributeConstants.h 的字符串值）。
const ATTR_CHILDREN: &str = "AXChildren";
const ATTR_ROLE: &str = "AXRole";
const ATTR_TITLE: &str = "AXTitle";
const ATTR_DESCRIPTION: &str = "AXDescription";
const ATTR_IDENTIFIER: &str = "AXIdentifier";
const ATTR_ENABLED: &str = "AXEnabled";
const ATTR_POSITION: &str = "AXPosition";
const ATTR_SIZE: &str = "AXSize";
const ATTR_WINDOWS: &str = "AXWindows";
const ATTR_MENU_BAR: &str = "AXMenuBar";
/// Electron/Chromium 的 AX 懒加载开关：置 true 后才向辅助功能暴露完整树。
const ATTR_MANUAL_ACCESSIBILITY: &str = "AXManualAccessibility";

/// AX 元素引用（RAII：持有 +1 引用，Drop 时 `CFRelease`）。
struct AxElement(CFTypeRef);

impl AxElement {
    /// 包装 Create-Rule（+1 引用）返回的元素；空指针返回 None。
    fn from_create_rule(raw: CFTypeRef) -> Option<Self> {
        if raw.is_null() {
            None
        } else {
            Some(Self(raw))
        }
    }
}

impl Drop for AxElement {
    fn drop(&mut self) {
        // SAFETY: self.0 来自 AXUIElementCreateApplication / CopyAttributeValue
        // 等 Create-Rule 调用，持有 +1 引用，释放义务由本类型承担。
        unsafe { core_foundation::base::CFRelease(self.0) };
    }
}

/// AX 属性值引用（RAII，同 [`AxElement`]）。
struct AxValue(CFTypeRef);

impl Drop for AxValue {
    fn drop(&mut self) {
        // SAFETY: 同 AxElement——CopyAttributeValue 的 Create-Rule 出参。
        unsafe { core_foundation::base::CFRelease(self.0) };
    }
}

/// 读单个属性值（无该属性/读取失败返回 None，`AXError` 不外露——调用方按
/// 缺失处理即可，dsh 备忘：子树读失败不中断遍历）。
fn copy_attribute(element: &AxElement, name: &str) -> Option<AxValue> {
    let key = CFString::new(name);
    let mut value: CFTypeRef = std::ptr::null();
    // SAFETY: value 为 Create-Rule 出参，成功时由 AxValue 接管释放。
    let error = unsafe {
        crate::ax_api::AXUIElementCopyAttributeValue(
            element.0,
            key.as_CFTypeRef() as CFStringRef,
            &mut value,
        )
    };
    if error == crate::ax_api::AX_ERROR_SUCCESS && !value.is_null() {
        Some(AxValue(value))
    } else {
        // 失败路径：系统已置空出参，无需释放。
        None
    }
}

/// 读字符串属性。
fn string_attribute(element: &AxElement, name: &str) -> Option<String> {
    let value = copy_attribute(element, name)?;
    // SAFETY: AXRole/AXTitle 等的值恒为 CFString，借用不接管释放。
    let s = unsafe { CFString::wrap_under_get_rule(value.0 as CFStringRef) };
    Some(s.to_string())
}

/// 读布尔属性（缺失时返回 None，由调用方给默认值）。
fn bool_attribute(element: &AxElement, name: &str) -> Option<bool> {
    let value = copy_attribute(element, name)?;
    Some(value.0 == CFBoolean::true_value().as_CFTypeRef())
}

/// 读子元素数组（分批拷贝；读失败返回空——遍历降级不中断）。
fn children_of(element: &AxElement) -> Vec<AxElement> {
    let key = CFString::new(ATTR_CHILDREN);
    let mut count: isize = 0;
    // SAFETY: count 为出参。
    let error = unsafe {
        crate::ax_api::AXUIElementGetAttributeValueCount(
            element.0,
            key.as_CFTypeRef() as CFStringRef,
            &mut count,
        )
    };
    if error != crate::ax_api::AX_ERROR_SUCCESS || count <= 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut index: isize = 0;
    while index < count {
        let mut values: CFArrayRef = std::ptr::null();
        // SAFETY: values 为 Create-Rule 出参数组，成功时由 wrap_under_create_rule 接管。
        let error = unsafe {
            crate::ax_api::AXUIElementCopyAttributeValues(
                element.0,
                key.as_CFTypeRef() as CFStringRef,
                index,
                CHILDREN_BATCH,
                &mut values,
            )
        };
        if error != crate::ax_api::AX_ERROR_SUCCESS || values.is_null() {
            break;
        }
        let array = unsafe { CFArray::<CFType>::wrap_under_create_rule(values) };
        let got = array.len();
        for item in &array {
            let raw = item.as_CFTypeRef();
            if !raw.is_null() {
                out.push(ax_element_retain(raw));
            }
        }
        index += got;
    }
    out
}

/// 对数组元素做 +1 引用拷贝（数组释放后子元素仍需存活）。
fn ax_element_retain(raw: CFTypeRef) -> AxElement {
    // SAFETY: raw 由 CFArray 借出，retain 后交给 AxElement 管理。
    unsafe { core_foundation::base::CFRetain(raw) };
    AxElement(raw)
}

/// 读元素的物理像素 bbox：`AXPosition` + `AXSize`（任一缺失返回 None）。
fn bbox_of(element: &AxElement) -> Option<[i32; 4]> {
    let position = copy_attribute(element, ATTR_POSITION)?;
    let [x, y] = crate::ax_api::ax_value_point(position.0)?;
    let size = copy_attribute(element, ATTR_SIZE)?;
    let [width, height] = crate::ax_api::ax_value_size(size.0)?;
    Some([x as i32, y as i32, width as i32, height as i32])
}

/// 从元素提取的纯数据描述。
struct ElementInfo {
    control_type: String,
    name: String,
    automation_id: Option<String>,
    bbox: Option<[i32; 4]>,
    enabled: bool,
}

/// 提取登记所需的元素属性；`AXRole` 读取失败（元素已失效等）返回 None。
fn describe_element(element: &AxElement) -> Option<ElementInfo> {
    let control_type = string_attribute(element, ATTR_ROLE)?;
    // 标题与描述互为补充：多数按钮在 AXTitle，工具栏项在 AXDescription。
    let title = string_attribute(element, ATTR_TITLE).unwrap_or_default();
    let description = string_attribute(element, ATTR_DESCRIPTION).unwrap_or_default();
    let name = if title.is_empty() { description } else { title };
    let automation_id = string_attribute(element, ATTR_IDENTIFIER).filter(|aid| !aid.is_empty());
    Some(ElementInfo {
        control_type,
        name,
        automation_id,
        bbox: bbox_of(element),
        enabled: bool_attribute(element, ATTR_ENABLED).unwrap_or(true),
    })
}

/// 快照过滤：跳过禁用与零尺寸元素（AX 无离屏概念；自身进程在 app 层已排除）。
fn is_snapshot_worthy(info: &ElementInfo) -> bool {
    let nonzero_bbox = info
        .bbox
        .map(|[_, _, width, height]| width > 0 && height > 0)
        .unwrap_or(true);
    info.enabled && nonzero_bbox
}

/// 元素去重键（ADR-013 D3 的 AX 等价物）：子索引链在单次快照内唯一且稳定。
fn path_key(path: &[usize]) -> String {
    let joined: Vec<String> = path.iter().map(ToString::to_string).collect();
    format!("path:{}", joined.join("/"))
}

/// 深度优先遍历的共享上下文：固定参数 + 可变累计状态的借用聚合。
///
/// 与 UIA 版的 [`crate::uia_worker::WalkCtx`] 同构，外加 `app_pid`（AX 元素
/// 无独立 pid 属性，整棵子树归属起点 app）。
struct WalkCtx<'a> {
    state: &'a UiState,
    app_pid: u32,
    window_title: &'a str,
    /// 当前遍历窗口的 CGWindowID（经标题匹配，供窗口级截图；菜单栏为 None）。
    hwnd: Option<isize>,
    budget: &'a mut usize,
    lines: &'a mut Vec<String>,
    truncated: &'a mut bool,
    /// 本次快照已登记元素的键（ADR-013 D3）。
    seen: &'a mut HashSet<String>,
}

/// 深度优先遍历 AX 子树：登记 ref 并追加快照行。
///
/// `path` 为从遍历根到当前元素的子索引链（根为空链），登记进 [`RefEntry::path`]
/// 供 `UiAction` 重解析。语义与 UIA 版 [`crate::uia_worker::walk_subtree`] 一致：
/// 过滤禁用/零尺寸元素；预算耗尽置 `truncated`；已登记元素不重复输出但仍递归。
fn walk_subtree(
    ctx: &mut WalkCtx<'_>,
    element: &AxElement,
    indent: usize,
    remaining_depth: u32,
    path: &[usize],
) {
    if *ctx.budget == 0 {
        *ctx.truncated = true;
        return;
    }
    let Some(info) = describe_element(element).filter(is_snapshot_worthy) else {
        return;
    };
    if !ctx.seen.insert(path_key(path)) {
        if remaining_depth <= 1 {
            return;
        }
        for (index, child) in children_of(element).iter().enumerate() {
            let mut child_path = path.to_vec();
            child_path.push(index);
            walk_subtree(ctx, child, indent + 1, remaining_depth - 1, &child_path);
            if *ctx.budget == 0 {
                break;
            }
        }
        return;
    }
    let id = ctx.state.register(RefEntry {
        runtime_id: None,
        automation_id: info.automation_id.clone(),
        path: Some(path.to_vec()),
        name: info.name.clone(),
        control_type: info.control_type.clone(),
        pid: ctx.app_pid,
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
    for (index, child) in children_of(element).iter().enumerate() {
        let mut child_path = path.to_vec();
        child_path.push(index);
        walk_subtree(ctx, child, indent + 1, remaining_depth - 1, &child_path);
        if *ctx.budget == 0 {
            break;
        }
    }
}

/// 辅助功能权限门禁（D4）：未授权时报可操作错误，不弹系统弹窗。
fn require_permission() -> Result<(), String> {
    if crate::ax_api::accessibility_trusted() {
        return Ok(());
    }
    Err(
        "UiSnapshot requires the Accessibility permission, which is not granted yet. \
         Ask the user to add ava in System Settings → Privacy & Security → Accessibility, \
         then retry."
            .to_string(),
    )
}

/// pid → app 根元素（失败返回 None：窗口枚举后进程可能已退出）。
fn app_element(pid: u32) -> Option<AxElement> {
    // SAFETY: 返回 Create-Rule（+1）元素，由 AxElement 接管释放。
    let raw = unsafe { crate::ax_api::AXUIElementCreateApplication(pid as i32) };
    AxElement::from_create_rule(raw)
}

/// 为 app 元素设置消息超时并尝试开启 Electron 的 AX 懒加载（失败均忽略：
/// 非 Electron 应用会拒绝 `AXManualAccessibility` 写入，属预期）。
fn prime_app_element(app: &AxElement) {
    // SAFETY: 两个调用均为无出参的 AX C API。
    unsafe {
        crate::ax_api::AXUIElementSetMessagingTimeout(app.0, AX_MESSAGING_TIMEOUT);
    }
    let key = CFString::new(ATTR_MANUAL_ACCESSIBILITY);
    let true_value = CFBoolean::true_value();
    unsafe {
        crate::ax_api::AXUIElementSetAttributeValue(
            app.0,
            key.as_CFTypeRef() as CFStringRef,
            true_value.as_CFTypeRef(),
        );
    }
}

/// app 的全部 AX 窗口（属性缺失/无窗口返回空）。
fn windows_of(app: &AxElement) -> Vec<AxElement> {
    let Some(value) = copy_attribute(app, ATTR_WINDOWS) else {
        return Vec::new();
    };
    // SAFETY: AXWindows 的值恒为 CFArray，借用不接管释放。
    let array = unsafe { CFArray::<CFType>::wrap_under_get_rule(value.0 as CFArrayRef) };
    array
        .iter()
        .filter_map(|item| {
            let raw = item.as_CFTypeRef();
            if raw.is_null() {
                None
            } else {
                Some(ax_element_retain(raw))
            }
        })
        .collect()
}

/// app 的菜单栏（绝大多数应用都有；缺失返回 None）。
fn menubar_of(app: &AxElement) -> Option<AxElement> {
    let value = copy_attribute(app, ATTR_MENU_BAR)?;
    // SAFETY: AXMenuBar 的值为单个 AXUIElement（Create-Rule 出参已被 AxValue 接管），
    // 此处 +1 引用交由返回的 AxElement 管理。
    Some(ax_element_retain(value.0))
}

/// AX 窗口标题。
fn window_title_of(window: &AxElement) -> String {
    string_attribute(window, ATTR_TITLE).unwrap_or_default()
}

/// 按 AX 标题把 AX 窗口匹配回 CGWindowList 窗口，取其 `CGWindowID` 作 hwnd。
///
/// 双向子串匹配容忍标题轻微不同步（省略号截断等）；匹配不上返回 None，
/// 该子树仍照常遍历（仅无 hwnd）。
fn match_hwnd(app_windows: &[AppWindow], ax_title: &str) -> Option<isize> {
    if ax_title.is_empty() {
        return None;
    }
    app_windows
        .iter()
        .find(|window| {
            let cg_title = window.title.as_str();
            if cg_title.is_empty() {
                return false;
            }
            let ax_lower = ax_title.to_ascii_lowercase();
            let cg_lower = cg_title.to_ascii_lowercase();
            ax_lower.contains(&cg_lower) || cg_lower.contains(&ax_lower)
        })
        .map(|window| window.hwnd)
}

/// 遍历一个窗口根并登记（根 path 为空链，子元素按 AXChildren 索引展开）。
fn walk_root(ctx: &mut WalkCtx<'_>, root: &AxElement, max_depth: u32) {
    walk_subtree(ctx, root, 0, max_depth, &[]);
}

/// 菜单栏根的 path 哨兵：窗口子树与菜单栏子树共用一次快照的 `seen` 键空间，
/// 而两者的根 path 都是空链会冲突，故菜单栏根用 `usize::MAX` 前缀隔离；
/// `UiAction` 重解析（M3）时以 `window_title` 为空识别菜单栏登记、跳过该哨兵。
const MENUBAR_PATH_SENTINEL: usize = usize::MAX;

/// 遍历一个 app 并登记，返回实际遍历的 AX 窗口数。
///
/// - `want_title`：`Some` 时仅遍历 AX 标题含该子串的窗口（`WindowTitle` 目标，
///   与 UIA 版一致不遍历菜单栏）；
/// - `include_menubar`：是否遍历菜单栏（`WindowTitle` 目标为 false）；
/// - 窗口标题经 CG 窗口列表匹配出 `CGWindowID`（供窗口级截图；缺屏幕录制权限
///   时 CG 标题全空、匹配降级为 None，仅影响 hwnd 不影响树遍历）。
#[allow(clippy::too_many_arguments)]
fn walk_app(
    state: &UiState,
    pid: u32,
    app_windows: &[AppWindow],
    want_title: Option<&str>,
    include_menubar: bool,
    max_depth: u32,
    budget: &mut usize,
    lines: &mut Vec<String>,
    truncated: &mut bool,
    seen: &mut HashSet<String>,
) -> usize {
    let Some(app) = app_element(pid) else {
        return 0;
    };
    prime_app_element(&app);
    let want_lower = want_title.map(str::to_ascii_lowercase);
    let mut matched_windows = 0usize;
    for window in windows_of(&app) {
        if *budget == 0 {
            *truncated = true;
            return matched_windows;
        }
        let ax_title = window_title_of(&window);
        if let Some(want) = &want_lower {
            if !ax_title.to_ascii_lowercase().contains(want) {
                continue;
            }
        }
        let hwnd = match_hwnd(app_windows, &ax_title);
        let mut ctx = WalkCtx {
            state,
            app_pid: pid,
            window_title: &ax_title,
            hwnd,
            budget,
            lines,
            truncated,
            seen,
        };
        walk_root(&mut ctx, &window, max_depth);
        matched_windows += 1;
    }
    if include_menubar {
        if let Some(menubar) = menubar_of(&app) {
            if *budget == 0 {
                *truncated = true;
                return matched_windows;
            }
            let mut ctx = WalkCtx {
                state,
                app_pid: pid,
                window_title: "",
                hwnd: None,
                budget,
                lines,
                truncated,
                seen,
            };
            walk_subtree(&mut ctx, &menubar, 0, max_depth, &[MENUBAR_PATH_SENTINEL]);
        }
    }
    matched_windows
}

/// 单次快照：权限门禁 → 解析目标 app → 遍历 AX 树。
pub(crate) async fn snapshot(
    state: &Arc<UiState>,
    target: SnapshotTarget,
    max_depth: u32,
    max_elements: usize,
    _expand_menus_flag: bool,
) -> Result<SnapshotOutput, String> {
    let state = Arc::clone(state);
    run_blocking(move || snapshot_once(&state, target, max_depth, max_elements)).await
}

/// 快照同步部分（专用线程内执行）。
///
/// 目标解析（D3，不依赖屏幕录制权限）：
/// - `Desktop`：候选 app 取全部可见窗口的 pid 去重；
/// - `WindowTitle`：同样取全部 pid，标题匹配在 AX 侧做（`AXTitle` 只需辅助
///   功能权限；CG 标题仅用于 hwnd 匹配）；
/// - `AppId`：按 [`crate::app_discovery::resolve_app_windows`] 的 exe 派生过滤。
fn snapshot_once(
    state: &Arc<UiState>,
    target: SnapshotTarget,
    max_depth: u32,
    max_elements: usize,
) -> Result<SnapshotOutput, String> {
    require_permission()?;
    let self_pid = std::process::id();
    // 目标 → 窗口列表（AppId 已过滤归属；其余分支取全量再统一排除自身）。
    let all_windows = match &target {
        SnapshotTarget::AppId(app_id) => {
            crate::app_discovery::resolve_app_windows(app_id, self_pid)?
        }
        SnapshotTarget::Desktop | SnapshotTarget::WindowTitle(_) => {
            crate::app_discovery::enumerate_windows()?
        }
    };
    let want_app_id = match &target {
        SnapshotTarget::AppId(app_id) => Some(app_id.trim().to_ascii_lowercase()),
        _ => None,
    };
    let mut groups: Vec<(u32, Vec<AppWindow>)> = Vec::new();
    for window in all_windows.iter().filter(|window| window.pid != self_pid) {
        if let Some(want) = &want_app_id {
            if crate::app_discovery::derive_app_id(window.exe_path.as_deref(), "unknown") != *want {
                continue;
            }
        }
        match groups.iter_mut().find(|(pid, _)| *pid == window.pid) {
            Some((_, windows)) => windows.push(window.clone()),
            None => groups.push((window.pid, vec![window.clone()])),
        }
    }
    if groups.is_empty() {
        return Err("No visible windows found on desktop.".to_string());
    }

    // 新快照：清空旧登记表并分配快照 ID（ADR-009 D1/D2）。
    let snapshot_id = state.begin_snapshot();
    let mut lines = Vec::new();
    let mut truncated = false;
    let mut budget = max_elements;
    let mut seen = HashSet::new();
    let mut matched_windows = 0usize;
    for (pid, windows) in &groups {
        if budget == 0 {
            truncated = true;
            break;
        }
        matched_windows += walk_app(
            state,
            *pid,
            windows,
            match &target {
                SnapshotTarget::WindowTitle(want) => Some(want.as_str()),
                _ => None,
            },
            !matches!(target, SnapshotTarget::WindowTitle(_)),
            max_depth,
            &mut budget,
            &mut lines,
            &mut truncated,
            &mut seen,
        );
    }

    // AX 侧标题无一命中：给出比空树更明确的错误（CG 标题可能因权限缺失不可用，
    // 故不在枚举阶段预检）。
    if let SnapshotTarget::WindowTitle(want) = &target {
        if matched_windows == 0 {
            return Err(format!(
                "No AX window title contains '{want}'. Open the target app first, or use target 'desktop' to list all windows."
            ));
        }
    }

    if lines.is_empty() {
        return Ok(SnapshotOutput {
            lines,
            truncated: false,
            snapshot_id,
            note: Some(
                "AX tree is empty. The app may not expose accessibility data yet (ava \
                 enables Electron's AXManualAccessibility automatically; plain AppKit apps \
                 may need a re-run), or windows may have closed. Re-run ListApps, or fall \
                 back to the `computer` tool (screenshot + coordinates)."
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

// ===== UiAction（ADR-008 M3）：语义动作执行 =====

/// 语义动作的 AX 执行计划（纯决策，可单测）。
#[derive(Debug, PartialEq, Eq)]
enum AxPlan {
    /// 调用 AX 动作（`AXPress` 系，异步投递，无法立即验证）。
    Action(&'static str),
    /// 写属性并读回校验（`AXValue`/`AXSelected`/`AXFocused`）。
    SetProperty(&'static str),
    /// AX 无对应语义：bbox 中心坐标兜底（enigo）。
    MouseFallback,
    /// 平台不支持且无安全兜底（点击类兜底会引入副作用）。
    Unsupported(&'static str),
}

/// 语义动作 → AX 计划映射（D3：`AXPress` 优先，setter 读回验证，scroll 坐标兜底）。
///
/// `toggle` 复用 `AXPress`（AX 开关/复选框的切换动作即 press，无需区分状态翻转
/// 方向）；`expand` 同为 `AXPress`（菜单项展开子菜单）；`collapse` 在 AX 中无
/// 对应动作（菜单失去焦点自动收起），不支持且不做点击兜底。
fn action_plan(action: &str) -> AxPlan {
    match action {
        "click" | "toggle" | "expand" => AxPlan::Action("AXPress"),
        "set_value" => AxPlan::SetProperty("AXValue"),
        "select" => AxPlan::SetProperty("AXSelected"),
        "focus" => AxPlan::SetProperty("AXFocused"),
        "scroll" => AxPlan::MouseFallback,
        "collapse" => AxPlan::Unsupported(
            "collapse has no AX counterpart on macOS: menus collapse when they lose focus. \
             Skip it, or take a new UiSnapshot to observe the current state.",
        ),
        // 工具层枚举校验在前，此分支仅为后端直调兜底。
        _ => AxPlan::Unsupported("unsupported action"),
    }
}

/// AX 版 stale 诊断文案：path 链代替 RuntimeId（D3 重解析主路径）。
fn stale_message(entry: &RefEntry) -> String {
    let path = entry
        .path
        .as_ref()
        .map(|path| {
            path.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("/")
        })
        .unwrap_or_else(|| "-".to_string());
    format!(
        "ref is stale: element (path='{path}', Name='{}') no longer matches. The UI may have \
         changed — call UiSnapshot again and use the new refs.",
        entry.name
    )
}

/// 沿登记的 path 链从根下探到目标元素，终点做同一性校验（AXRole + AXTitle）。
///
/// 中途索引越界或终点 `AXRole`/`AXTitle` 与登记不符（子索引是位置身份，UI 变化
/// 后可能指向别的元素）均判定 stale——宁可失败也不误操作。
fn resolve_entry_element(entry: &RefEntry) -> Result<AxElement, String> {
    let Some(path) = entry.path.as_ref() else {
        return Err(stale_message(entry));
    };
    let app = app_element(entry.pid).ok_or_else(|| stale_message(entry))?;
    prime_app_element(&app);
    // 菜单栏登记：根是 AXMenuBar，path[0] 是 [`MENUBAR_PATH_SENTINEL`]，从链首剔除；
    // 窗口登记：根是 AXTitle 精确匹配的窗口（快照时登记的即完整 AX title）。
    let (root, chain): (AxElement, &[usize]) = if entry.window_title.is_empty() {
        let menubar = menubar_of(&app).ok_or_else(|| stale_message(entry))?;
        (menubar, path.get(1..).unwrap_or(&[]))
    } else {
        let window = windows_of(&app)
            .into_iter()
            .find(|window| window_title_of(window) == entry.window_title)
            .ok_or_else(|| stale_message(entry))?;
        (window, path)
    };
    let mut current = root;
    for index in chain {
        let Some(child) = children_of(&current).into_iter().nth(*index) else {
            return Err(stale_message(entry));
        };
        current = child;
    }
    let info = describe_element(&current).ok_or_else(|| stale_message(entry))?;
    if info.control_type != entry.control_type || info.name != entry.name {
        return Err(stale_message(entry));
    }
    Ok(current)
}

/// 元素中心坐标：优先重解析后的新鲜 bbox（UI 可能已移动），退回快照时登记值。
fn element_center(entry: &RefEntry, element: &AxElement) -> Option<(i32, i32)> {
    let [x, y, width, height] = bbox_of(element).or(entry.bbox)?;
    Some((x + width / 2, y + height / 2))
}

/// click 类动作的坐标兜底：仅当 `AXPress` 明确不被支持时（`ActionUnsupported`）
/// 才用 bbox 中心合成鼠标点击；其余错误（应用忙、元素失效）如实上抛。
fn click_fallback(
    entry: &RefEntry,
    element: &AxElement,
    ax_error: i32,
) -> Result<ActionOutcome, String> {
    if ax_error != crate::ax_api::AX_ERROR_ACTION_UNSUPPORTED {
        return Err(crate::ax_api::ax_error_message(ax_error).to_string());
    }
    let (x, y) = element_center(entry, element)
        .ok_or("Element has no usable bbox for the click fallback; take a new UiSnapshot.")?;
    crate::ui_backend::click_at_point(x, y)?;
    Ok(ActionOutcome {
        pattern: "MouseClick".into(),
        resolved: "enigo-fallback".into(),
        verified: false,
        note: Some(
            "AXPress was unsupported; synthesized a mouse click instead. Synthetic input is \
             asynchronous; call UiSnapshot to confirm the UI changed."
                .into(),
        ),
    })
}

/// 写字符串属性并读回校验（`set_value`）。
fn set_value_verified(element: &AxElement, wanted: &str) -> Result<ActionOutcome, String> {
    let key = CFString::new("AXValue");
    let text = CFString::new(wanted);
    // SAFETY: 无出参的 AX C API。
    let error = unsafe {
        crate::ax_api::AXUIElementSetAttributeValue(
            element.0,
            key.as_CFTypeRef() as CFStringRef,
            text.as_CFTypeRef(),
        )
    };
    if error == crate::ax_api::AX_ERROR_ATTRIBUTE_UNSUPPORTED {
        return Err(
            "Element does not support writing AXValue; focus it and use the `computer` type \
             action instead."
                .to_string(),
        );
    }
    if error != crate::ax_api::AX_ERROR_SUCCESS {
        return Err(crate::ax_api::ax_error_message(error).to_string());
    }
    let applied = string_attribute(element, "AXValue").is_some_and(|actual| actual == wanted);
    if applied {
        Ok(ActionOutcome {
            pattern: "AXValue".into(),
            resolved: "pattern".into(),
            verified: true,
            note: None,
        })
    } else {
        Ok(ActionOutcome {
            pattern: "AXValue".into(),
            resolved: "pattern".into(),
            verified: false,
            note: Some(
                "Value read-back did not match the requested text; call UiSnapshot to confirm \
                 the UI changed."
                    .into(),
            ),
        })
    }
}

/// 写布尔属性并读回校验（`select` → `AXSelected`、`focus` → `AXFocused`）。
fn set_bool_verified(
    element: &AxElement,
    name: &str,
    pattern: &str,
) -> Result<ActionOutcome, String> {
    let key = CFString::new(name);
    let true_value = CFBoolean::true_value();
    // SAFETY: 无出参的 AX C API。
    let error = unsafe {
        crate::ax_api::AXUIElementSetAttributeValue(
            element.0,
            key.as_CFTypeRef() as CFStringRef,
            true_value.as_CFTypeRef(),
        )
    };
    if error == crate::ax_api::AX_ERROR_ATTRIBUTE_UNSUPPORTED {
        return Err(format!(
            "Element does not support writing {name}; take a new UiSnapshot to pick a \
             differently operable element."
        ));
    }
    if error != crate::ax_api::AX_ERROR_SUCCESS {
        return Err(crate::ax_api::ax_error_message(error).to_string());
    }
    let applied = bool_attribute(element, name).unwrap_or(false);
    if applied {
        Ok(ActionOutcome {
            pattern: pattern.into(),
            resolved: "pattern".into(),
            verified: true,
            note: None,
        })
    } else {
        Ok(ActionOutcome {
            pattern: pattern.into(),
            resolved: "pattern".into(),
            verified: false,
            note: Some(
                "State read-back did not change as expected; call UiSnapshot to confirm the UI \
                 changed."
                    .into(),
            ),
        })
    }
}

/// 单次动作：权限门禁 → path 链重解析 → 按 [`action_plan`] 执行。
fn perform_action_once(
    state: &Arc<UiState>,
    action: &str,
    ref_id: u32,
    value: Option<String>,
    direction: Option<String>,
) -> Result<ActionOutcome, String> {
    require_permission()?;
    let Some(entry) = state.entry(ref_id) else {
        return Err(format!(
            "UiAction: unknown ref {ref_id}; call UiSnapshot first and use a ref from its output."
        ));
    };
    let element = resolve_entry_element(&entry)?;
    match action_plan(action) {
        AxPlan::Action(name) => {
            let error = perform_ax_action(&element, name);
            match error {
                Ok(()) => Ok(ActionOutcome {
                    pattern: name.into(),
                    resolved: "pattern".into(),
                    verified: false,
                    note: Some(
                        "AX actions are asynchronous; call UiSnapshot to confirm the UI changed."
                            .into(),
                    ),
                }),
                Err(error) => click_fallback(&entry, &element, error),
            }
        }
        AxPlan::SetProperty(name) => match action {
            "set_value" => set_value_verified(&element, value.as_deref().unwrap_or_default()),
            "select" => set_bool_verified(&element, name, "AXSelected"),
            "focus" => set_bool_verified(&element, name, "AXFocused"),
            _ => unreachable!("SetProperty plans are only emitted for the actions above"),
        },
        AxPlan::MouseFallback => {
            let up = matches!(direction.as_deref(), Some("up"));
            let (x, y) = element_center(&entry, &element).ok_or(
                "Element has no usable bbox for the scroll fallback; take a new UiSnapshot.",
            )?;
            crate::ui_backend::scroll_at_point(x, y, up)?;
            Ok(ActionOutcome {
                pattern: "MouseScroll".into(),
                resolved: "enigo-fallback".into(),
                verified: false,
                note: Some(
                    "Scroll amount was not verified; call UiSnapshot to confirm the UI changed."
                        .into(),
                ),
            })
        }
        AxPlan::Unsupported(message) => Err(message.to_string()),
    }
}

/// `AXUIElementPerformAction` 的薄封装（错误码返回给调用方决定兜底）。
fn perform_ax_action(element: &AxElement, name: &str) -> Result<(), i32> {
    let action = CFString::new(name);
    // SAFETY: 无出参的 AX C API。
    let error = unsafe {
        crate::ax_api::AXUIElementPerformAction(element.0, action.as_CFTypeRef() as CFStringRef)
    };
    if error == crate::ax_api::AX_ERROR_SUCCESS {
        Ok(())
    } else {
        Err(error)
    }
}

/// `UiAction` 入口（专用线程内执行）。
pub(crate) async fn action(
    state: &Arc<UiState>,
    action: &str,
    ref_id: u32,
    value: Option<String>,
    direction: Option<String>,
) -> Result<ActionOutcome, String> {
    let state = Arc::clone(state);
    let action = action.to_string();
    run_blocking(move || perform_action_once(&state, &action, ref_id, value, direction)).await
}

#[cfg(test)]
#[path = "ax_worker_tests.rs"]
mod tests;
