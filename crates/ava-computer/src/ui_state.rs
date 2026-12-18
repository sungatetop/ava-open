//! 语义化桌面操作工具的共享会话状态：ref 登记表与快照行序列化（纯数据，跨线程安全）。
//!
//! 只存纯数据标识符（UIA RuntimeId / AutomationId / Name / ControlType / PID /
//! 窗口 HWND 与标题 / bbox / 子索引路径），不存平台元素指针 —— `UiAction` 按 ref
//! 在目标窗口内**重解析**元素，天然规避元素过期（UI 变化）与线程亲和性问题。
//!
//! 快照语义（ADR-009）：每次 `UiSnapshot` **整体替换**登记表并生成新快照 ID，
//! 旧 ref 立即失效（返回 `unknown ref`），避免模型在 UI 已变化时静默操作错元素。
//! 元素重解析优先用 UIA RuntimeId（桌面内唯一且稳定），其次 AutomationId，
//! 最后 Name+ControlType —— 与 dsh 的 `Snapshot.Elements` 语义对齐。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

/// 快照中登记的一个可操作元素（纯数据）。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RefEntry {
    /// UIA RuntimeId（桌面内唯一，重解析首选依据；取不到时为 None）。
    pub runtime_id: Option<Vec<i32>>,
    /// UIA AutomationId / macOS AXIdentifier（可能为空：多数控件无此属性）。
    pub automation_id: Option<String>,
    /// 元素子索引链：app 根 → window → … 逐层子元素索引（macOS 重解析主路径；
    /// Windows 无对应概念，恒为 None）。
    pub path: Option<Vec<usize>>,
    /// UIA Name / AX Title。
    pub name: String,
    /// ControlType / AX Role 标签（如 "Button"，与快照行展示一致）。
    pub control_type: String,
    /// 所属进程 PID（重解析时定位窗口）。
    pub pid: u32,
    /// 所属顶层窗口 HWND（重解析时优先按句柄定位，避免标题变化导致 stale）。
    pub hwnd: Option<isize>,
    /// 所属顶层窗口标题（HWND 不可用时的回退定位依据）。
    pub window_title: String,
    /// 物理像素矩形 [x, y, w, h]（取不到时为 None）。
    pub bbox: Option<[i32; 4]>,
}

/// 语义化桌面操作工具共享状态：自增 ref 编号 + ref → 元素登记表 + 当前快照 ID。
///
/// ref 编号跨快照单调递增（不复用），但登记表在每次快照时**整体替换**：
/// 旧 ref 不再可解析，`UiAction` 会返回 `unknown ref` 引导重新快照。
#[derive(Default)]
pub(crate) struct UiState {
    next_ref: AtomicU32,
    next_snapshot: AtomicU64,
    refs: Mutex<HashMap<u32, RefEntry>>,
    snapshot_id: Mutex<String>,
}

impl UiState {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// 开始一次新快照：分配快照 ID 并清空旧登记表（ADR-009 D1/D2）。
    ///
    /// 返回本次快照 ID，供 `UiSnapshot` 输出与后续诊断使用。
    pub(crate) fn begin_snapshot(&self) -> String {
        let seq = self.next_snapshot.fetch_add(1, Ordering::Relaxed) + 1;
        let id = format!("snap-{seq}");
        self.refs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        *self
            .snapshot_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = id.clone();
        id
    }

    /// 登记一个元素并分配 ref 编号。
    pub(crate) fn register(&self, entry: RefEntry) -> u32 {
        let id = self.next_ref.fetch_add(1, Ordering::Relaxed) + 1;
        self.refs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, entry);
        id
    }

    /// 读取 ref 对应的登记项（不存在返回 None）。
    pub(crate) fn entry(&self, id: u32) -> Option<RefEntry> {
        self.refs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&id)
            .cloned()
    }
}

/// 截断过长文本（保持单行快照可读）。
fn clamp_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let truncated: String = text.chars().take(max_chars).collect();
    format!("{truncated}…")
}

/// 序列化一行快照：`ref={id} {control_type} '{name}'[ AutomationId={aid}][ bbox=[x,y,w,h]]`。
///
/// `indent` 为层级缩进（每级两空格）；Name / AutomationId 超长时截断。
pub(crate) fn serialize_row(
    indent: usize,
    id: u32,
    control_type: &str,
    name: &str,
    automation_id: Option<&str>,
    bbox: Option<[i32; 4]>,
) -> String {
    let pad = "  ".repeat(indent);
    let mut line = format!(
        "{pad}ref={id} {control_type} '{}'",
        clamp_text(name, 80)
    );
    if let Some(aid) = automation_id.filter(|aid| !aid.is_empty()) {
        line.push_str(&format!(" AutomationId={}", clamp_text(aid, 60)));
    }
    if let Some([x, y, w, h]) = bbox {
        line.push_str(&format!(" bbox=[{x},{y},{w},{h}]"));
    }
    line
}

#[cfg(test)]
#[path = "ui_state_tests.rs"]
mod tests;
