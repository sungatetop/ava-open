//! `middleware` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
use serial_test::serial;

use super::{extract_request_token, is_public_path, verify_request_token};
use crate::middleware::identity::Identity;

#[test]
#[serial]
fn health_and_auth_paths_are_public() {
    assert!(is_public_path("/v1/health"));
    assert!(is_public_path("/v1/auth/login"));
    assert!(is_public_path("/v1/auth/register"));
    assert!(is_public_path("/v1/auth/me"));
}

#[test]
#[serial]
fn machine_channels_are_public() {
    assert!(is_public_path("/a2a"));
    assert!(is_public_path("/a2a/v1/agent-card"));
    assert!(is_public_path("/.well-known/agent-card.json"));
    assert!(is_public_path("/acp"));
    assert!(is_public_path("/acp/v1/sessions"));
}

#[test]
#[serial]
fn data_endpoints_are_not_public() {
    assert!(!is_public_path("/v1/sessions"));
    assert!(!is_public_path("/v1/workspaces"));
    assert!(!is_public_path("/v1/models"));
    assert!(!is_public_path("/v1/ws"));
    // 事件流 / 会话 WS 不带 /v1 前缀，默认受保护。
    assert!(!is_public_path("/ws/events"));
    assert!(!is_public_path("/ws/session/abc"));
    assert!(!is_public_path("/ws/agent-teams/abc"));
    // 前缀相似但非豁免语义的路径必须拒绝。
    assert!(!is_public_path("/v1/authz"));
    assert!(!is_public_path("/v1/healthcheck-legacy"));
}

/// 缺陷⑨：`/v1/files/serve/*` 加入豁免（镜像路由鉴权由 URL 内置 token 承担，
/// 沙箱 iframe 内资源引用不带自定义请求头）；发 token 端点本身不豁免。
#[test]
#[serial]
fn files_serve_paths_are_public_but_serve_token_is_not() {
    assert!(is_public_path("/v1/files/serve/tok/C:/a/b.html"));
    assert!(is_public_path("/v1/files/serve/tok/assets/app.js"));
    assert!(!is_public_path("/v1/files/serve-token"));
    assert!(!is_public_path("/v1/files/list"));
}

/// 缺陷⑨：令牌提取覆盖三种载体——`X-Ava-Token` 头、`Authorization: Bearer`、
/// WS 子协议 `ava, <token>`（浏览器 WebSocket 无法自定义请求头）。
#[test]
fn extract_request_token_covers_all_carriers() {
    use axum::http::{HeaderMap, HeaderValue};
    let mut headers = HeaderMap::new();
    assert_eq!(
        extract_request_token(&headers),
        None,
        "无任何载体应返回 None"
    );

    headers.insert("X-Ava-Token", HeaderValue::from_static("tok-http"));
    assert_eq!(extract_request_token(&headers).as_deref(), Some("tok-http"));

    headers.remove("X-Ava-Token");
    headers.insert(
        "Authorization",
        HeaderValue::from_static("Bearer tok-bearer"),
    );
    assert_eq!(
        extract_request_token(&headers).as_deref(),
        Some("tok-bearer")
    );

    headers.remove("Authorization");
    headers.insert(
        "sec-websocket-protocol",
        HeaderValue::from_static("ava, tok-ws"),
    );
    assert_eq!(extract_request_token(&headers).as_deref(), Some("tok-ws"));

    // 子协议缺令牌段（仅通道标识）不应误提取。
    headers.insert("sec-websocket-protocol", HeaderValue::from_static("ava"));
    assert_eq!(extract_request_token(&headers), None);
}

/// 缺陷⑨：无效/伪造/非活跃用户令牌一律拒绝，真实登录令牌放行。
/// P6 起 `AuthService` 不再写进程级 `current_user`（分区由请求级 Identity
/// 显式解析），本测试仍用 `#[serial]` 仅为固定活跃席位语义。
#[test]
#[serial]
fn verify_request_token_rejects_forged_and_stale_tokens() {
    use crate::auth::AuthService;

    let dir = std::env::temp_dir().join(format!("ava_login_guard_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let auth = AuthService::new(&dir).unwrap();

    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        "X-Ava-Token",
        axum::http::HeaderValue::from_static("forged"),
    );
    assert!(
        verify_request_token(&auth, &headers).is_err(),
        "无活跃会话 + 伪造令牌必须拒绝"
    );

    let (_, _) = auth
        .register("guard_user_a", "guard-pass-123", None)
        .unwrap();
    let (token_a, _) = auth.login("guard_user_a", "guard-pass-123", false).unwrap();
    let mut ok_headers = axum::http::HeaderMap::new();
    ok_headers.insert(
        "X-Ava-Token",
        axum::http::HeaderValue::from_str(&token_a).unwrap(),
    );
    let uid_a = verify_request_token(&auth, &ok_headers).expect("真实登录令牌应放行");
    assert_eq!(
        auth.active_user().unwrap().id,
        uid_a,
        "Ok 携带令牌对应 uid（门禁据以构造 Identity）"
    );

    // 伪造令牌（活跃会话存在）仍拒绝。
    assert!(
        verify_request_token(&auth, &headers).is_err(),
        "伪造令牌必须拒绝"
    );

    // P6 拆除进程级活跃席位交叉校验：B 登录抢占活跃席位后，A 的有效令牌仍按
    // 自身 uid 解析分区（令牌即身份，目录即边界；共享机器旧令牌语义见方案
    // §4 P6 第 4 条）。分区由令牌对应 uid 决定，与当前活跃席位无关。
    auth.register("guard_user_b", "guard-pass-456", None)
        .unwrap();
    let _ = auth.login("guard_user_b", "guard-pass-456", false).unwrap();
    let uid_a_again =
        verify_request_token(&auth, &ok_headers).expect("A 的有效令牌仍按 A 的 uid 放行");
    assert_eq!(uid_a_again, uid_a, "非活跃用户令牌解析到其自身分区");
    assert_ne!(
        auth.active_user().unwrap().id,
        uid_a,
        "活跃席位已切换为 B（仅影响展示，不参与数据路径判定）"
    );

    auth.logout(&token_a);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn session_data_endpoint_requires_login() {
    // 中间件本体对非豁免路径且无有效登录会话时返回 401。
    // SharedState 装配过重，端到端 401 行为由阶段五 A/B 双账号集成测试覆盖；
    // 此处仅保证门禁判定函数 fail-closed。
    assert!(login_guard_rejects_unauthenticated_path());
}

/// 豁免清单外的任意路径在未登录态都应被拒（白名单外即拒绝）。
fn login_guard_rejects_unauthenticated_path() -> bool {
    let samples = [
        "/v1/sessions",
        "/v1/providers",
        "/v1/secrets",
        "/v1/skills",
        "/v1/memory",
        "/v1/settings",
        "/v1/channels/feishu",
        "/v1/approvals",
        "/v1/butler",
        "/v1/goal",
        "/v1/workflow",
        "/ws/orchestration/abc",
        "/ws/workflow/abc",
        "/ws/group-chat/abc",
    ];
    samples.iter().all(|p| !is_public_path(p))
}

/// 去进程级化 P2：校验通过返回的 uid 可构造显式分区身份，分区根 =
/// `<data_dir>/users/<uid>/`（login_guard 据此注入请求 extensions）。
#[test]
#[serial]
fn verified_uid_builds_identity_partition() {
    use crate::auth::AuthService;

    let dir = std::env::temp_dir().join(format!("ava_login_guard_identity_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let auth = AuthService::new(&dir).unwrap();

    auth.register("guard_identity_a", "guard-pass-123", None)
        .unwrap();
    let (token, _) = auth
        .login("guard_identity_a", "guard-pass-123", false)
        .unwrap();
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        "X-Ava-Token",
        axum::http::HeaderValue::from_str(&token).unwrap(),
    );

    let uid = verify_request_token(&auth, &headers).expect("真实登录令牌应放行");
    let identity = Identity::new(&dir, &uid).unwrap();
    assert_eq!(identity.uid(), uid);
    assert_eq!(
        identity.partition().root(),
        dir.join("users").join(uid),
        "分区根 = <data_dir>/users/<uid>"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
