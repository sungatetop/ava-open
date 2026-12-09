//! 语义化桌面操作工具的共享会话状态：ref 登记表与快照行序列化（纯数据，跨线程安全）。
//!
//! 只存纯数据标识符（AutomationId/AXIdentifier / Name / ControlType|Role / PID /
//! 窗口标题 / bbox / 子索引路径），不存平台元素指针 —— `UiAction` 按 ref 在目标
//! 窗口内**重解析**元素，天然规避元素过期（UI 变化）与线程亲和性问题；ref 编号
//! 仅当轮快照内有意义。Windows UIA 与 macOS AX（Phase 2 接入）后端共用本模块。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

/// 快照中登记的一个可操作元素（纯数据）。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RefEntry {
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
    /// 所属顶层窗口标题（重解析时定位窗口）。
    pub window_title: String,
    /// 物理像素矩形 [x, y, w, h]（取不到时为 None）。
    pub bbox: Option<[i32; 4]>,
}

/// 语义化桌面操作工具共享状态：自增 ref 编号 + ref → 元素登记表。
///
/// ref 编号跨快照单调递增、登记表不清理：UI 未变化时旧 ref 仍可解析，
/// UI 变化时由 `UiAction` 重解析失败自然暴露为 stale，引导模型重新快照。
#[derive(Default)]
pub(crate) struct UiState {
    next_ref: AtomicU32,
    refs: Mutex<HashMap<u32, RefEntry>>,
}

impl UiState {
    pub(crate) fn new() -> Self {
        Self::default()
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
