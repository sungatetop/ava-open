//! 欢迎页（Welcome）端点：个性化卡片读取与后台生成触发。

use axum::extract::State;
use axum::Json;
use serde_json::{json, Value};

use ava_server::sessions::SessionInfo;
use ava_server::welcome::{
    defaults, truncate_chars, WelcomeContext, WelcomeService, WelcomeSessionBrief,
};

use crate::SharedState;
use ava_server::middleware::Identity;

/// GET /v1/welcome：返回缓存欢迎数据（无缓存时返回 defaults）。
///
/// 陈旧（fingerprint 不一致或超时）且默认模型可用时，惰性触发后台生成；
/// 响应不阻塞，`refreshing: true` 提示前端稍后重拉。
pub async fn get_welcome(State(state): State<SharedState>, identity: Identity) -> Json<Value> {
    let sessions = state.sessions.list(identity.partition()).await;
    let fingerprint = WelcomeService::fingerprint(&sessions);
    let cached = state.welcome.load(identity.partition());
    let stale = cached
        .as_ref()
        .is_none_or(|d| WelcomeService::is_stale(d, &fingerprint));
    let refreshing = if stale {
        state.welcome.try_spawn_generate(
            identity.partition(),
            build_context(&state, identity.partition(), &sessions, &fingerprint).await,
        )
    } else {
        false
    };
    let (welcome, source) = match cached {
        Some(d) => (serde_json::to_value(d).unwrap_or(json!(null)), "cached"),
        None => (
            serde_json::to_value(defaults()).unwrap_or(json!(null)),
            "default",
        ),
    };
    Json(json!({ "welcome": welcome, "source": source, "refreshing": refreshing }))
}

/// POST /v1/welcome/refresh：强制后台重新生成（CAS，生成中返回 refreshing: false）。
pub async fn refresh_welcome(State(state): State<SharedState>, identity: Identity) -> Json<Value> {
    let sessions = state.sessions.list(identity.partition()).await;
    let fingerprint = WelcomeService::fingerprint(&sessions);
    let refreshing = state.welcome.try_spawn_generate(
        identity.partition(),
        build_context(&state, identity.partition(), &sessions, &fingerprint).await,
    );
    Json(json!({ "ok": true, "refreshing": refreshing }))
}

/// 组装生成上下文：最近 10 个会话 + 记忆描述与索引。
async fn build_context(
    state: &SharedState,
    partition: &ava_harness::transcript::UserPartition,
    sessions: &[SessionInfo],
    fingerprint: &str,
) -> WelcomeContext {
    let sessions_brief = if sessions.is_empty() {
        "（暂无会话）".to_string()
    } else {
        sessions
            .iter()
            .take(10)
            .map(|s| {
                // 工作空间路径随会话一并给出：模型据此为卡片标注归属（前端点击时
                // 切到该工作空间新建会话），避免卡片内容与落点工作空间错配。
                if s.workspace_path.trim().is_empty() {
                    format!("- {}（更新于 {}）", s.title, s.updated_at)
                } else {
                    format!(
                        "- {}（更新于 {}，工作空间：{}）",
                        s.title, s.updated_at, s.workspace_path
                    )
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    // 卡片归属白名单：仅允许最近会话实际出现过的工作空间路径（去重、保序）。
    let mut allowed_workspaces: Vec<String> = Vec::new();
    for s in sessions.iter().take(10) {
        let path = s.workspace_path.trim();
        if !path.is_empty() && !allowed_workspaces.iter().any(|w| w == path) {
            allowed_workspaces.push(path.to_string());
        }
    }

    // 最近会话摘要：welcome_query 的结构化输出（跨工作空间可见）。
    let recent_sessions = sessions
        .iter()
        .take(10)
        .map(|s| WelcomeSessionBrief {
            title: s.title.clone(),
            updated_at: s.updated_at.clone(),
            workspace_path: s.workspace_path.trim().to_string(),
        })
        .collect();

    let mut memory_parts: Vec<String> = Vec::new();
    // 记忆按 active_workspace 解析（M3/Q1）：无 active workspace 时不注入记忆简报。
    if let Some(ws) = state.active_workspace().await {
        if let Ok(store) = state.memory.store_for(partition, std::path::Path::new(&ws)) {
            if let Ok(entry) = store.entrypoint() {
                let entry = entry.trim();
                if !entry.is_empty() {
                    memory_parts.push(format!("记忆索引：{}", truncate_chars(entry, 600)));
                }
            }
            if let Ok(headers) = store.list() {
                let lines = headers
                    .iter()
                    .take(10)
                    .filter(|h| !h.description.trim().is_empty())
                    .map(|h| format!("- {}", h.description.trim()))
                    .collect::<Vec<_>>();
                if !lines.is_empty() {
                    memory_parts.push(format!("记忆主题：\n{}", lines.join("\n")));
                }
            }
        }
    }
    let memory_brief = if memory_parts.is_empty() {
        "（暂无记忆）".to_string()
    } else {
        memory_parts.join("\n")
    };

    WelcomeContext {
        sessions_brief,
        memory_brief,
        fingerprint: fingerprint.to_string(),
        allowed_workspaces,
        recent_sessions,
    }
}
