//! 分析后端注册表。

use std::collections::HashMap;
use std::sync::Mutex;

use crate::instinct::InstinctCandidate;
use crate::types::SkillObservation;

/// 后端上下文。
#[derive(Debug, Clone, Default)]
pub struct ObserverBackendContext {
    pub project_id: Option<String>,
    pub project_name: Option<String>,
}

/// 观察分析后端 trait。
pub trait ObserverBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn analyze(
        &self,
        observations: &[SkillObservation],
        ctx: &ObserverBackendContext,
    ) -> Vec<InstinctCandidate>;
}

type BackendBox = Box<dyn ObserverBackend>;

#[derive(Default)]
struct Registry {
    backends: HashMap<&'static str, BackendBox>,
    /// 活动后端名（拥有所有权：`set_active_observer_backend` 接受任意 `&str`，
    /// 用 `String` 避免旧实现的 `to_owned().leak()` 每次切换都泄漏一块内存）。
    active: Option<String>,
}


static REGISTRY: Mutex<Option<Registry>> = Mutex::new(None);

fn with_registry<T>(f: impl FnOnce(&mut Registry) -> T) -> T {
    let mut guard = REGISTRY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let reg = guard.get_or_insert_with(Registry::default);
    f(reg)
}

/// 注册后端（首个注册者成为默认）。
pub fn register_observer_backend(backend: Box<dyn ObserverBackend>) {
    with_registry(|reg| {
        if reg.active.is_none() {
            reg.active = Some(backend.name().to_owned());
        }
        reg.backends.insert(backend.name(), backend);
    });
}

/// 切换活动后端。
pub fn set_active_observer_backend(name: &str) -> Result<(), String> {
    with_registry(|reg| {
        if reg.backends.contains_key(name) {
            reg.active = Some(name.to_owned());
            Ok(())
        } else {
            Err(format!("Observer backend \"{name}\" is not registered"))
        }
    })
}

/// 取活动后端名。
pub fn active_backend_name() -> Option<String> {
    with_registry(|reg| reg.active.clone())
}

/// 列出后端名。
pub fn list_observer_backends() -> Vec<&'static str> {
    with_registry(|reg| reg.backends.keys().copied().collect())
}

/// 重置（测试用）。
pub fn reset_observer_backends_for_test() {
    let mut guard = REGISTRY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = None;
}

/// 用活动后端分析。
pub fn analyze_with_active_backend(
    observations: &[SkillObservation],
    ctx: &ObserverBackendContext,
) -> Result<Vec<InstinctCandidate>, String> {
    with_registry(|reg| {
        let name = reg.active.as_deref().ok_or_else(|| {
            "No observer backend is active — register one before analyzing".to_string()
        })?;
        let backend = reg
            .backends
            .get(name)
            .ok_or_else(|| format!("Observer backend \"{name}\" is not registered"))?;
        Ok(backend.analyze(observations, ctx))
    })
}

#[cfg(test)]
#[path = "backend_tests.rs"]
mod tests;
