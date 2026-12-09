//! `session` — 会话级可变的运行时状态。
//!
//! 权限模式可在运行时切换
//! （/plan、/mode），温度可运行时覆盖（/fast），effort / output-style 影响生成。
//! 通过 `Arc<Mutex<SessionState>>` 在 `SessionPermissionEngine` 与 slash handlers 间共享。

use std::sync::{Arc, Mutex};

/// 会话级可变状态。
#[derive(Debug, Clone)]
pub struct SessionState {
    /// 权限模式（default / acceptEdits / bypassPermissions / plan）。
    pub permission_mode: String,
    /// 进入 plan 前的模式。
    pub pre_plan_mode: Option<String>,
    /// 温度覆盖（/fast）。
    pub temperature: Option<f32>,
    /// effort（low / medium / high）。
    pub effort: String,
    /// output-style（concise / detailed / auto）。
    pub output_style: String,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            permission_mode: "default".into(),
            pre_plan_mode: None,
            temperature: None,
            effort: "medium".into(),
            output_style: "auto".into(),
        }
    }
}

impl SessionState {
    /// 进入 plan 模式（记录原模式）。
    pub fn enter_plan(&mut self) {
        if self.permission_mode != "plan" {
            self.pre_plan_mode = Some(self.permission_mode.clone());
        }
        self.permission_mode = "plan".into();
    }

    /// 退出 plan 模式（恢复进入前的模式）。
    pub fn exit_plan(&mut self) {
        let restore = self.pre_plan_mode.take().unwrap_or_else(|| "default".into());
        self.permission_mode = restore;
    }

    /// 设置权限模式；切到 plan 记录原模式，切出清理。
    pub fn set_permission_mode(&mut self, mode: &str) {
        if mode == "plan" {
            self.enter_plan();
            return;
        }
        self.pre_plan_mode = None;
        self.permission_mode = mode.to_string();
    }
}

/// 共享句柄。
pub type SessionStateHandle = Arc<Mutex<SessionState>>;
