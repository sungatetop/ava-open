//! `auth` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 全部测试串行执行：登录/切号会改变进程内活跃席位（`active_user`），
//! 并发运行会相互覆盖导致断言失真。P6 起不再触碰进程级 `current_user`。

use super::*;
use serial_test::serial;

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava-auth-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
#[serial]
fn register_login_roundtrip() {
    let dir = temp_dir();
    let auth = AuthService::new(&dir).unwrap();
    let (token, user) = auth
        .register("alice", "password123", Some("Alice"))
        .unwrap();
    assert_eq!(user.username, "alice");
    assert_eq!(user.role, UserRole::User);
    // 密码不存明文
    let stored = auth.load_user("alice").unwrap().unwrap();
    assert!(!stored
        .password_hash
        .as_deref()
        .unwrap()
        .contains("password123"));
    // 登录成功
    let (token2, _) = auth.login("alice", "password123", false).unwrap();
    assert!(!token2.is_empty());
    assert_eq!(auth.current_user(&token).unwrap().username, "alice");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[serial]
fn rejects_duplicate_and_bad_credentials() {
    let dir = temp_dir();
    let auth = AuthService::new(&dir).unwrap();
    auth.register("bob", "password123", None).unwrap();
    assert!(matches!(
        auth.register("bob", "password123", None),
        Err(AuthError::UsernameTaken)
    ));
    assert!(matches!(
        auth.login("bob", "wrongpass", false),
        Err(AuthError::InvalidCredentials)
    ));
    assert!(matches!(
        auth.login("nobody", "password123", false),
        Err(AuthError::InvalidCredentials)
    ));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[serial]
fn rejects_weak_password_and_invalid_username() {
    let dir = temp_dir();
    let auth = AuthService::new(&dir).unwrap();
    assert!(matches!(
        auth.register("dave", "short", None),
        Err(AuthError::WeakPassword)
    ));
    assert!(matches!(
        auth.register("a!", "password123", None),
        Err(AuthError::InvalidUsername)
    ));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[serial]
fn logout_invalidates_token() {
    let dir = temp_dir();
    let auth = AuthService::new(&dir).unwrap();
    let (token, _) = auth.register("eve", "password123", None).unwrap();
    auth.logout(&token);
    assert!(matches!(
        auth.current_user(&token),
        Err(AuthError::InvalidToken)
    ));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[serial]
fn change_password() {
    let dir = temp_dir();
    let auth = AuthService::new(&dir).unwrap();
    let (token, _) = auth.register("frank", "password123", None).unwrap();
    auth.change_password(&token, "password123", "newpassword456")
        .unwrap();
    assert!(matches!(
        auth.login("frank", "oldpass", false),
        Err(AuthError::InvalidCredentials)
    ));
    assert!(auth.login("frank", "newpassword456", false).is_ok());
    std::fs::remove_dir_all(&dir).ok();
}

/// 活跃身份：未登录为 None；登录后为用户；多个会话并存时按最新会话；全部登出后回到 None。
#[test]
#[serial]
fn active_user_tracks_live_sessions() {
    let dir = temp_dir();
    let auth = AuthService::new(&dir).unwrap();
    assert!(auth.active_user().is_none());

    let (t1, _) = auth.register("gina", "password123", None).unwrap();
    assert_eq!(auth.active_user().unwrap().username, "gina");

    // 第二个用户的会话接管活跃身份。
    let (t2, _) = auth.register("hank", "password123", None).unwrap();
    assert_eq!(auth.active_user().unwrap().username, "hank");

    // 只登出其中一个：仍有有效会话，身份不该被清空。
    auth.logout(&t2);
    assert_eq!(auth.active_user().unwrap().username, "gina");

    auth.logout(&t1);
    assert!(auth.active_user().is_none());
    std::fs::remove_dir_all(&dir).ok();
}

/// 活跃身份分区与活跃身份同步：注册/切号即指向对应用户分区；全部登出回到公共根。
#[test]
#[serial]
fn active_partition_tracks_active_identity() {
    let dir = temp_dir();
    let auth = AuthService::new(&dir).unwrap();
    assert_eq!(auth.active_partition().root(), dir, "未登录 → 公共根");
    let (t1, u1) = auth.register("paul", "password123", None).unwrap();
    assert_eq!(
        auth.active_partition().uid(),
        Some(u1.id.as_str()),
        "注册即绑定对应用户分区"
    );
    // 第二个用户登录接管活跃分区（切号语义）。
    let (t2, u2) = auth.register("quinn", "password123", None).unwrap();
    assert_eq!(auth.active_partition().uid(), Some(u2.id.as_str()));
    // 只登出其中一个：仍有活跃会话，分区保持。
    auth.logout(&t2);
    assert_eq!(auth.active_partition().uid(), Some(u1.id.as_str()));
    auth.logout(&t1);
    assert_eq!(auth.active_partition().root(), dir, "全部登出 → 回公共根");
    std::fs::remove_dir_all(&dir).ok();
}

/// 身份广播：登录/登出/资料变更都应推送新值。
#[test]
#[serial]
fn identity_broadcast_on_changes() {
    let dir = temp_dir();
    let auth = AuthService::new(&dir).unwrap();
    let mut rx = auth.subscribe_identity();
    assert!(rx.borrow().is_none());

    let (token, _) = auth.register("iris", "password123", None).unwrap();
    assert!(rx.has_changed().unwrap());
    assert_eq!(rx.borrow_and_update().as_ref().unwrap().username, "iris");

    auth.update_profile(
        &token,
        &ProfilePatch {
            nickname: Some("Iris N".into()),
            avatar: None,
            email: None,
        },
    )
    .unwrap();
    assert!(rx.has_changed().unwrap());
    assert_eq!(rx.borrow_and_update().as_ref().unwrap().nickname, "Iris N");

    auth.logout(&token);
    assert!(rx.has_changed().unwrap());
    assert!(rx.borrow_and_update().is_none());
    std::fs::remove_dir_all(&dir).ok();
}

// ---- 企业影子用户（ava_square 账号权威，方案 5.6.3）----

/// square 用户投影构造（沿用 square 侧 User JSON 契约字段）。
fn square_user(
    id: &str,
    name: &str,
    email: &str,
    role: &str,
    status: &str,
    phone: Option<&str>,
) -> crate::enterprise_auth::SquareUser {
    crate::enterprise_auth::SquareUser {
        id: id.to_string(),
        name: name.to_string(),
        email: email.to_string(),
        role: role.to_string(),
        status: status.to_string(),
        phone: phone.map(str::to_string),
        dept: Some("研发部".to_string()),
        position: None,
        created_at: Some(1_700_000_000),
    }
}

/// 影子用户首建：id 复用 square 用户 id、username = email、本地不持口令；
/// 二次同步：更新 nickname/role/status/phone，id/username 不变且不重复建号。
#[test]
#[serial]
fn upsert_shadow_user_creates_then_syncs() {
    let dir = temp_dir();
    let auth = AuthService::new(&dir).unwrap();
    let registry = "https://square.acme.com";
    let user = auth
        .upsert_shadow_user(
            registry,
            &square_user(
                "sq-1",
                "李四",
                "lisi@corp.com",
                "user",
                "active",
                Some("13800000000"),
            ),
        )
        .unwrap();
    assert_eq!(user.id, "sq-1");
    assert_eq!(user.username, "lisi@corp.com");
    assert_eq!(user.nickname, "李四");
    assert_eq!(user.password_hash, None);
    assert_eq!(user.external_source.as_deref(), Some("square"));
    assert_eq!(user.external_registry.as_deref(), Some(registry));
    assert_eq!(user.phone.as_deref(), Some("13800000000"));
    assert_eq!(user.role, UserRole::User);
    assert_eq!(user.status, UserStatus::Active);

    let promoted = square_user(
        "sq-1",
        "李四四",
        "lisi@corp.com",
        "admin",
        "disabled",
        Some("13900000000"),
    );
    let updated = auth.upsert_shadow_user(registry, &promoted).unwrap();
    assert_eq!(updated.id, "sq-1");
    assert_eq!(updated.username, "lisi@corp.com");
    assert_eq!(updated.nickname, "李四四");
    assert_eq!(updated.role, UserRole::Admin);
    assert_eq!(updated.status, UserStatus::Disabled);
    assert_eq!(updated.phone.as_deref(), Some("13900000000"));
    assert_eq!(auth.list_users().len(), 1);
    std::fs::remove_dir_all(&dir).ok();
}

/// 影子用户一律拒绝本地登录（口令裁决独占在企业通道），会话签发走企业链路。
#[test]
#[serial]
fn shadow_user_rejects_local_login_but_issues_enterprise_session() {
    let dir = temp_dir();
    let auth = AuthService::new(&dir).unwrap();
    let registry = "https://square.acme.com";
    let square = square_user("sq-2", "王五", "wangwu@corp.com", "user", "active", None);
    auth.upsert_shadow_user(registry, &square).unwrap();
    assert!(matches!(
        auth.login("wangwu@corp.com", "anypassword", false),
        Err(AuthError::InvalidCredentials)
    ));

    let (token, public) = auth.issue_enterprise_session(registry, &square).unwrap();
    assert_eq!(public.id, "sq-2");
    assert_eq!(public.nickname, "王五");
    assert_eq!(public.phone, None);
    assert_eq!(
        auth.current_user(&token).unwrap().username,
        "wangwu@corp.com"
    );
    assert!(auth.active_user().is_some());
    std::fs::remove_dir_all(&dir).ok();
}

/// 旧版每用户一文件的账号存储一次性迁移到 `accounts.json`（幂等）：
/// 旧 JSON（无影子字段、password_hash 为裸字符串）解析兼容；迁移成功后旧文件
/// 删除、损坏文件保留；二次构造不重复迁移、数据不丢。
#[test]
#[serial]
fn legacy_user_files_migrate_to_accounts_json() {
    let dir = temp_dir();
    let users_dir = dir.join("users");
    std::fs::create_dir_all(&users_dir).unwrap();
    let mut hasher = Sha256::new();
    hasher.update(b"oldalice");
    let digest = hex_encode(&hasher.finalize());
    let legacy_path = users_dir.join(format!("{}.json", &digest[..16]));
    let legacy = serde_json::json!({
        "id": "legacy-1", "username": "oldalice", "nickname": "Alice",
        "password_hash": "$argon2id$legacy", "avatar": null, "email": null,
        "role": "user", "status": "active",
        "created_at": "2025-01-01T00:00:00Z", "updated_at": "2025-01-01T00:00:00Z",
        "last_login_at": null
    });
    std::fs::write(&legacy_path, serde_json::to_string(&legacy).unwrap()).unwrap();
    // 损坏文件：保留不阻塞迁移。
    std::fs::write(users_dir.join("broken.json"), "{not json").unwrap();

    let auth = AuthService::new(&dir).unwrap();

    let user = auth.load_user("oldalice").unwrap().unwrap();
    assert_eq!(user.id, "legacy-1");
    assert_eq!(user.password_hash.as_deref(), Some("$argon2id$legacy"));
    assert_eq!(user.external_source, None);
    assert_eq!(user.external_registry, None);
    assert_eq!(user.phone, None);
    assert!(!legacy_path.exists(), "迁移成功后旧文件应删除");
    assert!(users_dir.join("broken.json").exists(), "解析失败文件保留");
    assert!(users_dir.join("accounts.json").exists(), "应生成账号注册表");

    // 幂等：二次构造不重复迁移、数据不丢。
    let auth2 = AuthService::new(&dir).unwrap();
    assert_eq!(auth2.list_users().len(), auth.list_users().len());
    assert_eq!(auth2.load_user("oldalice").unwrap().unwrap().id, "legacy-1");
    std::fs::remove_dir_all(&dir).ok();
}
