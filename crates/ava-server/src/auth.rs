//! 账号体系（M19）：用户注册 / 登录 / 登出 / 资料与令牌管理。
//!
//! 遵循 `docs/spec/ava-platform-srs.md` M19 需求：
//! - 密码使用 Argon2id 加盐哈希，禁止明文存储。
//! - 登录态使用高熵随机 `session_token`，仅存服务端哈希与前端本地存储。
//! - 账号注册表存于 `<data_dir>/users/accounts.json`（全量用户数组）；各账号
//!   私有数据落 `<data_dir>/users/<user_id>/` 分区（用户级数据隔离，分区由
//!   请求级 `Identity` / 座位查询显式解析，不写进程级当前用户）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use argon2::password_hash::{
    rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString,
};
use argon2::Argon2;
use ava_harness::transcript::UserPartition;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 用户角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserRole {
    User,
    Admin,
}

/// 用户状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserStatus {
    Active,
    Disabled,
    Pending,
}

/// 用户记录（对外序列化时不含 password_hash）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub username: String,
    pub nickname: String,
    /// 本地口令哈希：`None` = 本地不持口令（企业影子用户），口令裁决在权威注册中心。
    #[serde(default)]
    pub password_hash: Option<String>,
    pub avatar: Option<String>,
    pub email: Option<String>,
    /// 企业手机号（影子用户的登录标识之一；本地账号为 `None`）。
    #[serde(default)]
    pub phone: Option<String>,
    pub role: UserRole,
    pub status: UserStatus,
    pub created_at: String,
    pub updated_at: String,
    pub last_login_at: Option<String>,
    /// 权威来源：`None` = 本地账号；`Some("square")` = ava_square 影子用户。
    #[serde(default)]
    pub external_source: Option<String>,
    /// 权威注册中心地址（影子用户所属的 square）。
    #[serde(default)]
    pub external_registry: Option<String>,
}

impl User {
    /// 对外安全的用户视图（剔除密码哈希）。
    pub fn public(&self) -> UserPublic {
        UserPublic {
            id: self.id.clone(),
            username: self.username.clone(),
            nickname: self.nickname.clone(),
            avatar: self.avatar.clone(),
            email: self.email.clone(),
            phone: self.phone.clone(),
            role: self.role,
            status: self.status,
            created_at: self.created_at.clone(),
            last_login_at: self.last_login_at.clone(),
        }
    }
}

/// 对外用户视图（无敏感字段）。
#[derive(Debug, Clone, Serialize)]
pub struct UserPublic {
    pub id: String,
    pub username: String,
    pub nickname: String,
    pub avatar: Option<String>,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub role: UserRole,
    pub status: UserStatus,
    pub created_at: String,
    pub last_login_at: Option<String>,
}

/// 认证错误。
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("用户名已存在")]
    UsernameTaken,
    #[error("用户名或密码错误")]
    InvalidCredentials,
    #[error("账号已被禁用")]
    Disabled,
    #[error("用户名规则不符：3-32 位字母/数字/下划线")]
    InvalidUsername,
    #[error("密码强度不足：至少 8 位")]
    WeakPassword,
    #[error("令牌无效或已过期")]
    InvalidToken,
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Json(#[from] serde_json::Error),
    #[error("认证存储初始化失败: {0}")]
    Init(String),
}

/// 令牌会话。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct TokenSession {
    user_id: String,
    /// 令牌哈希（用于比对，不存明文令牌）。
    token_hash: String,
    expires_at: String,
    created_at: String,
    /// 签发序号（单调递增）：同一秒内多次登录时用于确定"最新活跃会话"。
    #[serde(default)]
    seq: u64,
}

/// 身份切换回调：以本次活跃分区为入参（同步调用，回调内不得跨 `.await`）。
/// 仅在 `refresh_identity`（登录/切号/登出）时触发。
pub type IdentitySwitchCallback = Arc<dyn Fn(&UserPartition) + Send + Sync>;

/// 存量数据归属兜底用户：最早创建的 `admin` 账号，无 admin 则取最早创建账号。
///
/// 供启动期一次性迁移（如团队数据分区收编，ADR-008）在无法判定归属时兜底。
/// 直接读 `<data>/users/accounts.json`（不构造 [`AuthService`]，避免迁移期副作用）；
/// 注册表缺失/损坏返回 `None`（调用方据此保留原数据不迁移）。
pub fn earliest_owner_uid(data_dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(data_dir.join("users").join(ACCOUNTS_FILE)).ok()?;
    let users: Vec<User> = serde_json::from_str(&raw).ok()?;
    let earliest = |filter: fn(&User) -> bool| {
        users
            .iter()
            .filter(|u| filter(u))
            .min_by_key(|u| u.created_at.parse::<u64>().unwrap_or(u64::MAX))
            .map(|u| u.id.clone())
    };
    earliest(|u| u.role == UserRole::Admin).or_else(|| earliest(|_| true))
}

/// 认证服务：用户 CRUD + 密码哈希 + 令牌签发/校验。
pub struct AuthService {
    /// 数据根目录（`<data_dir>`）：用户分区迁移的公共层来源与分区根。
    data_dir: PathBuf,
    /// 用户存储层目录（`<data_dir>/users/`）：内含账号注册表 `accounts.json`
    /// 与各用户分区目录 `<user_id>/`（用户级数据隔离）。
    users_dir: PathBuf,
    /// 账号注册表文件（`<data_dir>/users/accounts.json`，全量用户数组）。
    accounts_path: PathBuf,
    /// 令牌会话落盘文件（`<data_dir>/auth_sessions.json`，仅存哈希）。
    sessions_path: PathBuf,
    /// token_hash → 会话（启动时从磁盘恢复；签发/吊销时落盘，重启不掉登录态）。
    sessions: Mutex<HashMap<String, TokenSession>>,
    /// 账号注册表读-改-写串行锁（并发注册/登录防丢更新）。
    store_lock: Mutex<()>,
    /// 当前活跃登录身份的变更广播（登录/登出/资料变更后刷新）。
    /// 订阅方（广场注册）据此刷新 AgentCard，无需重启进程。
    identity: tokio::sync::watch::Sender<Option<UserPublic>>,
    /// 身份切换后的同步回调（装配期注入，见 [`Self::set_on_identity_switch`]）：
    /// `refresh_identity` 在 `db::prewarm` 之后以本次活跃分区调用，供路由索引
    /// 等内存态跟随分区切换（分区由调用方显式传入，不读进程级当前用户）。
    on_identity_switch: Mutex<Option<IdentitySwitchCallback>>,
}

impl AuthService {
    pub fn new(data_dir: &Path) -> Result<Self, AuthError> {
        let users_dir = data_dir.join("users");
        std::fs::create_dir_all(&users_dir).map_err(|e| AuthError::Init(e.to_string()))?;
        let sessions_path = data_dir.join("auth_sessions.json");
        let sessions = Self::load_sessions(&sessions_path);
        let (identity, _) = tokio::sync::watch::channel(None);
        let service = Self {
            data_dir: data_dir.to_path_buf(),
            accounts_path: users_dir.join(ACCOUNTS_FILE),
            users_dir,
            sessions_path,
            sessions: Mutex::new(sessions),
            store_lock: Mutex::new(()),
            identity,
            on_identity_switch: Mutex::new(None),
        };
        // 旧版每用户一文件的账号存储一次性收敛到 accounts.json（幂等）。
        service.migrate_legacy_users();
        // 重启后从磁盘恢复的登录态：先把旧布局公共层用户数据收敛进该账号
        // 分区（幂等，阶段三），再绑定进程级当前用户（后续落盘自然落分区）。
        if let Some(user) = service.active_user() {
            service.migrate_legacy_data(&user.id);
        }
        service.refresh_identity();
        Ok(service)
    }

    /// 订阅活跃登录身份变更（`None` 表示当前无有效登录会话）。
    pub fn subscribe_identity(&self) -> tokio::sync::watch::Receiver<Option<UserPublic>> {
        self.identity.subscribe()
    }

    /// 当前活跃登录用户：取未过期会话中创建时间最新的一个有。
    ///
    /// 判定依据是"是否仍存在任一有效会话"，而非"最后一次登录是谁"；
    /// 多终端同机登录时逐个登出不会误清身份。
    pub fn active_user(&self) -> Option<UserPublic> {
        let user_id = {
            let sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let now = Self::now_secs();
            sessions
                .values()
                .filter(|s| s.expires_at.parse::<u64>().unwrap_or(0) > now)
                .max_by_key(|s| s.seq)
                .map(|s| s.user_id.clone())
        }?;
        self.list_users()
            .into_iter()
            .find(|u| u.id == user_id && u.status == UserStatus::Active)
            .map(|u| u.public())
    }

    /// 注入身份切换回调（装配期调用一次；构造晚于 AuthService 的共享态经此
    /// 挂接，避免 AuthService 反向依赖 ProviderRouter / ModelStore 等模块）。
    pub fn set_on_identity_switch(&self, callback: IdentitySwitchCallback) {
        *self
            .on_identity_switch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(callback);
    }

    /// 活跃身份对应的用户分区（未登录 → 公共根）；装配期与启动恢复的统一入口
    /// （替代进程级 `from_current`，分区完全由活跃身份显式构造）。
    pub fn active_partition(&self) -> UserPartition {
        match self.active_user() {
            Some(u) => UserPartition::for_user(&self.data_dir, &u.id)
                .unwrap_or_else(|_| UserPartition::public(&self.data_dir)),
            None => UserPartition::public(&self.data_dir),
        }
    }

    /// 重新计算活跃身份并广播（无接收方时也会更新通道值，
    /// 保证重启后恢复的登录态能被后续订阅者读到）。
    fn refresh_identity(&self) {
        let active = self.active_user();
        // 连接池同步跟随分区：必须在本次 HTTP 响应返回前完成切换。若依赖
        // 异步订阅任务重绑，会与紧随登录/切号的请求竞速（e2e 实测 B 注册后
        // 首个列表请求可能仍读到旧分区数据）。分区由活跃身份显式构造，不再
        // 依赖进程级当前用户。
        let partition = self.active_partition();
        crate::db::prewarm(&partition);
        // 路由索引等内存态同步跟随分区（回调在锁外调用，避免回调内再取
        // router 锁时与本锁互持）。不重建则登录后首个 WS 握手 resolve_arc
        // 仍查启动期（旧分区）索引，报「未找到默认模型对应的 Provider」。
        let callback = self
            .on_identity_switch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(callback) = callback {
            callback(&partition);
        }
        let _ = self.identity.send_replace(active);
    }

    /// 从磁盘恢复会话（丢弃已过期项；文件缺失/损坏视为无会话）。
    fn load_sessions(path: &Path) -> HashMap<String, TokenSession> {
        let raw = match std::fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(_) => return HashMap::new(),
        };
        let map: HashMap<String, TokenSession> = serde_json::from_str(&raw).unwrap_or_default();
        let now = Self::now_secs();
        map.into_iter()
            .filter(|(_, s)| s.expires_at.parse::<u64>().unwrap_or(0) > now)
            .collect()
    }

    /// 会话表落盘（best-effort：仅存 token_hash，不落明文令牌）。
    fn persist_sessions(&self, sessions: &HashMap<String, TokenSession>) {
        if let Ok(raw) = serde_json::to_string_pretty(sessions) {
            if let Err(e) = std::fs::write(&self.sessions_path, raw) {
                tracing::warn!("auth: 会话落盘失败（登录态将不跨重启）: {e}");
            }
        }
    }

    // ---- 用户存储 ----

    /// 读取账号注册表全量（文件缺失视为空表；解析失败保留损坏现场后回空表）。
    fn load_accounts(&self) -> Vec<User> {
        let raw = match std::fs::read_to_string(&self.accounts_path) {
            Ok(raw) => raw,
            Err(_) => return Vec::new(),
        };
        match serde_json::from_str::<Vec<User>>(&raw) {
            Ok(users) => users,
            Err(error) => {
                // 损坏现场转存 `.bak` 后再回空表（UX 评审 P1-8）：直接覆盖写
                // 的历史文件若被截断，此副本是恢复全部账号的唯一凭据；转存
                // 失败仅告警（注册仍可继续，后续成功写盘自然修复注册表）。
                tracing::warn!(
                    path = %self.accounts_path.display(),
                    %error,
                    "accounts.json 解析失败，已回退空表（损坏文件保留为 .bak）"
                );
                let bak = self.accounts_path.with_extension("json.bak");
                if let Err(backup_error) = std::fs::copy(&self.accounts_path, &bak) {
                    tracing::warn!(
                        path = %bak.display(),
                        error = %backup_error,
                        "accounts.json 损坏现场转存失败"
                    );
                }
                Vec::new()
            }
        }
    }

    /// 写回账号注册表全量（读-改-写调用方须持 [`Self::store_lock`]；tmp+rename
    /// 原子写，防止覆盖写中途崩溃/掉电截断文件导致全部账号无法登录——UX 评审 P1-8）。
    fn save_accounts(&self, users: &[User]) -> Result<(), AuthError> {
        let raw = serde_json::to_string_pretty(users)?;
        let tmp = self.accounts_path.with_extension("json.tmp");
        std::fs::write(&tmp, raw)?;
        std::fs::rename(&tmp, &self.accounts_path)?;
        Ok(())
    }

    fn load_user(&self, username: &str) -> Result<Option<User>, AuthError> {
        Ok(self
            .load_accounts()
            .into_iter()
            .find(|u| u.username == username))
    }

    fn save_user(&self, user: &User) -> Result<(), AuthError> {
        let _guard = self
            .store_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut users = self.load_accounts();
        match users.iter_mut().find(|u| u.username == user.username) {
            Some(slot) => *slot = user.clone(),
            None => users.push(user.clone()),
        }
        self.save_accounts(&users)
    }

    /// 列出所有用户（用于管理系统）。
    pub fn list_users(&self) -> Vec<User> {
        self.load_accounts()
    }

    /// 旧版账号存储一次性迁移（幂等）：旧布局为 `<users_dir>/<username 哈希>.json`
    /// 每用户一文件；迁移把全部用户合并进 `accounts.json`，成功后删除旧文件。
    /// 解析失败的旧文件保留原样（不阻塞其余迁移）；`accounts.json` 已存在时跳过，
    /// 不存在旧文件则不产生 `accounts.json`（首次注册时自然创建）。
    fn migrate_legacy_users(&self) {
        if self.accounts_path.exists() {
            return;
        }
        let Ok(entries) = std::fs::read_dir(&self.users_dir) else {
            return;
        };
        let mut merged: Vec<User> = Vec::new();
        let mut legacy_files = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            match serde_json::from_str::<User>(&raw) {
                Ok(user) => {
                    merged.push(user);
                    legacy_files.push(path);
                }
                Err(e) => {
                    tracing::warn!("auth: 旧用户文件解析失败，保留待人工处理 {:?}: {e}", path)
                }
            }
        }
        if legacy_files.is_empty() {
            return;
        }
        if let Err(e) = self.save_accounts(&merged) {
            tracing::warn!("auth: 账号注册表迁移写入失败，旧文件保留待重试: {e}");
            return;
        }
        for path in &legacy_files {
            if let Err(e) = std::fs::remove_file(path) {
                tracing::warn!("auth: 旧用户文件清理失败（不影响账号数据）: {e}");
            }
        }
        tracing::info!(
            "auth: 已迁移 {} 个旧用户文件到 accounts.json",
            legacy_files.len()
        );
    }

    // ---- 密码哈希 ----

    fn hash_password(password: &str) -> Result<String, AuthError> {
        let salt = SaltString::generate(&mut OsRng);
        let argon2 = Argon2::default();
        argon2
            .hash_password(password.as_bytes(), &salt)
            .map(|h| h.to_string())
            .map_err(|e| AuthError::Init(e.to_string()))
    }

    fn verify_password(password: &str, hash: &str) -> bool {
        PasswordHash::new(hash)
            .map(|parsed| {
                Argon2::default()
                    .verify_password(password.as_bytes(), &parsed)
                    .is_ok()
            })
            .unwrap_or(false)
    }

    // ---- 令牌 ----

    fn generate_token() -> String {
        let mut bytes = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        hex_encode(&bytes)
    }

    fn hash_token(token: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(token.as_bytes());
        hex_encode(&hasher.finalize())
    }

    fn now_iso() -> String {
        // 简单 UTC 时间戳（ISO8601 风格），不引入额外 chrono 格式化依赖。
        use std::time::{SystemTime, UNIX_EPOCH};
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        // 秒级时间戳字符串，足够用于过期比较。
        secs.to_string()
    }

    fn now_secs() -> u64 {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    }

    /// 签发令牌（企业会话 7 天；本地登录 30 天、remember 延长至 90 天）。
    fn issue_token(&self, user_id: &str, ttl_secs: u64) -> String {
        let token = Self::generate_token();
        let token_hash = Self::hash_token(&token);
        let expires_at = (Self::now_secs() + ttl_secs).to_string();
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let seq = sessions.values().map(|s| s.seq).max().unwrap_or(0) + 1;
        let session = TokenSession {
            user_id: user_id.to_string(),
            token_hash: token_hash.clone(),
            expires_at,
            created_at: Self::now_iso(),
            seq,
        };
        sessions.insert(token_hash, session);
        self.persist_sessions(&sessions);
        token
    }

    /// 校验令牌，返回用户 id。
    pub(crate) fn validate_token(&self, token: &str) -> Result<String, AuthError> {
        let token_hash = Self::hash_token(token);
        let sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = sessions.get(&token_hash).ok_or(AuthError::InvalidToken)?;
        let now = Self::now_secs();
        let expires: u64 = session.expires_at.parse().unwrap_or(0);
        if now > expires {
            return Err(AuthError::InvalidToken);
        }
        Ok(session.user_id.clone())
    }

    fn revoke_token(&self, token: &str) {
        let token_hash = Self::hash_token(token);
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.remove(&token_hash);
        self.persist_sessions(&sessions);
    }

    // ---- 业务操作 ----

    pub fn register(
        &self,
        username: &str,
        password: &str,
        nickname: Option<&str>,
    ) -> Result<(String, UserPublic), AuthError> {
        let username = username.trim();
        if !is_valid_username(username) {
            return Err(AuthError::InvalidUsername);
        }
        if password.chars().count() < 8 {
            return Err(AuthError::WeakPassword);
        }
        if self.load_user(username)?.is_some() {
            return Err(AuthError::UsernameTaken);
        }
        let now = Self::now_iso();
        let user = User {
            id: uuid::Uuid::new_v4().to_string(),
            username: username.to_string(),
            nickname: nickname.unwrap_or(username).to_string(),
            password_hash: Some(Self::hash_password(password)?),
            avatar: None,
            email: None,
            phone: None,
            role: UserRole::User,
            status: UserStatus::Active,
            created_at: now.clone(),
            updated_at: now,
            last_login_at: None,
            external_source: None,
            external_registry: None,
        };
        self.save_user(&user)?;
        // 新注册账号不继承机器级遗留数据（UX 报告 P0-3）：旧布局收敛迁移仅适用
        // 于隔离改造前已存在的账号（升级路径）；注册即标记分区为全新，杜绝历史
        // 任务 / 管家对话泄漏进新用户视角。失败仅告警（登录路径重试标记写入）。
        if let Err(e) = crate::user_migration::mark_partition_fresh(&self.data_dir, &user.id) {
            tracing::warn!(user_id = user.id, error = %e, "auth: 新账号分区初始化失败（遗留数据继承防线未落盘，登录时重试）");
        }
        let token = self.issue_token(&user.id, LOCAL_SESSION_TTL_SECS);
        self.refresh_identity();
        Ok((token, user.public()))
    }

    /// 登录验证成功后：把旧布局公共层用户数据收敛进该账号分区
    /// （幂等，阶段三；失败仅告警，不阻断登录）。
    fn migrate_legacy_data(&self, user_id: &str) {
        // 迁移窗口先释放本进程对公共根库的连接句柄：Windows 下 rename 打开中
        // 的 SQLite 文件必失败（os error 32）。同源连接池换成内存替身，迁移
        // 完成后的 refresh_identity → db::prewarm 会将其重绑回分区真实路径。
        crate::db::close_all_pools_for(&self.data_dir);
        match crate::user_migration::run_user_data_migration(&self.data_dir, user_id) {
            Ok(report) if !report.moved.is_empty() => {
                tracing::info!(user_id, moved = ?report.moved, skipped = ?report.skipped, "auth: 旧布局公共层用户数据已迁移到用户分区");
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(user_id, error = %e, "auth: 用户分区迁移失败（旧数据保留在公共层，下次登录重试）")
            }
        }
    }

    pub fn login(
        &self,
        username: &str,
        password: &str,
        remember: bool,
    ) -> Result<(String, UserPublic), AuthError> {
        let user = self
            .load_user(username.trim())?
            .ok_or(AuthError::InvalidCredentials)?;
        // 影子用户（企业账号投影）本地不持口令：一律拒绝，强制走企业通道
        // （/v1/auth/enterprise/login），防止绕过 square 的口令裁决与状态管控。
        if user.external_source.is_some() {
            return Err(AuthError::InvalidCredentials);
        }
        let Some(hash) = user.password_hash.as_deref() else {
            return Err(AuthError::InvalidCredentials);
        };
        if !Self::verify_password(password, hash) {
            return Err(AuthError::InvalidCredentials);
        }
        if user.status == UserStatus::Disabled {
            return Err(AuthError::Disabled);
        }
        // 更新 last_login_at 并持久化。
        let mut user = user;
        user.last_login_at = Some(Self::now_iso());
        user.updated_at = Self::now_iso();
        self.save_user(&user)?;
        self.migrate_legacy_data(&user.id);
        let ttl = if remember {
            LOCAL_REMEMBER_TTL_SECS
        } else {
            LOCAL_SESSION_TTL_SECS
        };
        let token = self.issue_token(&user.id, ttl);
        self.refresh_identity();
        Ok((token, user.public()))
    }

    pub fn logout(&self, token: &str) {
        self.revoke_token(token);
        self.refresh_identity();
    }

    /// 按令牌获取当前用户。
    pub fn current_user(&self, token: &str) -> Result<User, AuthError> {
        let user_id = self.validate_token(token)?;
        self.list_users()
            .into_iter()
            .find(|u| u.id == user_id)
            .ok_or(AuthError::InvalidToken)
    }

    /// 按 uid 获取用户（去进程级化 B4）：供已注入 Identity 的数据端点解析用户
    /// 记录（如 square 上下文），替代二次令牌校验。uid 来自门禁构造的 Identity；
    /// 用户不存在时返回 InvalidToken（与 current_user 缺失语义一致）。
    pub fn user_by_id(&self, uid: &str) -> Result<User, AuthError> {
        self.list_users()
            .into_iter()
            .find(|u| u.id == uid)
            .ok_or(AuthError::InvalidToken)
    }

    /// 更新资料（昵称/头像/邮箱）。
    pub fn update_profile(
        &self,
        token: &str,
        patch: &ProfilePatch,
    ) -> Result<UserPublic, AuthError> {
        let user_id = self.validate_token(token)?;
        let mut user = self
            .list_users()
            .into_iter()
            .find(|u| u.id == user_id)
            .ok_or(AuthError::InvalidToken)?;
        if let Some(nickname) = &patch.nickname {
            user.nickname = nickname.clone();
        }
        if let Some(avatar) = &patch.avatar {
            user.avatar = Some(avatar.clone());
        }
        if let Some(email) = &patch.email {
            user.email = Some(email.clone());
        }
        user.updated_at = Self::now_iso();
        self.save_user(&user)?;
        self.refresh_identity();
        Ok(user.public())
    }

    /// 修改密码（校验旧密码）。
    pub fn change_password(
        &self,
        token: &str,
        old_password: &str,
        new_password: &str,
    ) -> Result<(), AuthError> {
        if new_password.chars().count() < 8 {
            return Err(AuthError::WeakPassword);
        }
        let user_id = self.validate_token(token)?;
        let mut user = self
            .list_users()
            .into_iter()
            .find(|u| u.id == user_id)
            .ok_or(AuthError::InvalidToken)?;
        // 影子用户本地不持口令：本地改密路径不适用（走 /v1/auth/enterprise/password）。
        let Some(hash) = user.password_hash.as_deref() else {
            return Err(AuthError::InvalidCredentials);
        };
        if !Self::verify_password(old_password, hash) {
            return Err(AuthError::InvalidCredentials);
        }
        user.password_hash = Some(Self::hash_password(new_password)?);
        user.updated_at = Self::now_iso();
        self.save_user(&user)
    }

    // ---- 企业影子用户（ava_square 账号权威，方案 5.6.3）----

    /// 新建或同步影子用户：按 `external_registry` + email 线性查找（桌面端用户量
    /// 极小），存在则更新 `nickname`/`role`/`status`/`phone`，不存在则新建——
    /// `id` 复用 square 用户 id、`username` = email、`password_hash` = `None`、
    /// `external_source` = `Some("square")`。
    ///
    /// 独立于 [`Self::register`] 的创建路径：影子用户 `username` 为 email，不满足
    /// `is_valid_username` 规则，绝不能复用本地注册校验。
    pub fn upsert_shadow_user(
        &self,
        registry_url: &str,
        square_user: &crate::enterprise_auth::SquareUser,
    ) -> Result<User, AuthError> {
        let email = square_user.email.trim();
        let role = map_square_role(&square_user.role);
        let status = map_square_status(&square_user.status);
        let existing = self.list_users().into_iter().find(|u| {
            u.external_registry.as_deref() == Some(registry_url)
                && u.email.as_deref().map(str::trim) == Some(email)
        });
        let is_new_user = existing.is_none();
        let user = match existing {
            Some(mut u) => {
                u.nickname = square_user.name.clone();
                u.role = role;
                u.status = status;
                u.phone = square_user.phone.clone();
                u.updated_at = Self::now_iso();
                u.last_login_at = Some(Self::now_iso());
                u
            }
            None => User {
                id: square_user.id.clone(),
                username: email.to_string(),
                nickname: square_user.name.clone(),
                password_hash: None,
                avatar: None,
                email: Some(email.to_string()),
                phone: square_user.phone.clone(),
                role,
                status,
                created_at: Self::now_iso(),
                updated_at: Self::now_iso(),
                last_login_at: Some(Self::now_iso()),
                external_source: Some("square".to_string()),
                external_registry: Some(registry_url.to_string()),
            },
        };
        self.save_user(&user)?;
        // 全新影子用户（企业首登）同样不继承机器级遗留数据（UX 报告 P0-3）：
        // 与本地注册一致，落盘即声明分区为全新；既有企业用户的旧布局迁移仍由
        // issue_enterprise_session 的 migrate_legacy_data 承担（有标记即 no-op）。
        if is_new_user {
            if let Err(e) = crate::user_migration::mark_partition_fresh(&self.data_dir, &user.id) {
                tracing::warn!(user_id = user.id, error = %e, "auth: 企业新账号分区初始化失败（遗留数据继承防线未落盘）");
            }
        }
        Ok(user)
    }

    /// 企业链路签发本地会话：upsert 影子用户 → 签发 7 天 TTL 会话（与 square JWT
    /// 对齐，square 停用员工后本地会话不至于长期悬空）→ 刷新身份广播。
    pub fn issue_enterprise_session(
        &self,
        registry_url: &str,
        square_user: &crate::enterprise_auth::SquareUser,
    ) -> Result<(String, UserPublic), AuthError> {
        let user = self.upsert_shadow_user(registry_url, square_user)?;
        self.migrate_legacy_data(&user.id);
        let token = self.issue_token(&user.id, ENTERPRISE_SESSION_TTL_SECS);
        self.refresh_identity();
        Ok((token, user.public()))
    }
}

/// 账号注册表文件名（`<data_dir>/users/accounts.json`）。
const ACCOUNTS_FILE: &str = "accounts.json";
/// 本地登录会话 TTL：30 天。
const LOCAL_SESSION_TTL_SECS: u64 = 30 * 86400;
/// 本地登录会话 TTL（remember）：90 天。
const LOCAL_REMEMBER_TTL_SECS: u64 = 90 * 86400;
/// 企业会话 TTL：7 天，与 square JWT 对齐（决策 D4）。
const ENTERPRISE_SESSION_TTL_SECS: u64 = 7 * 86400;

/// square `role`（"admin"/"user"）→ 本地 [`UserRole`]（未知值回退 `User`）。
fn map_square_role(role: &str) -> UserRole {
    match role {
        "admin" => UserRole::Admin,
        _ => UserRole::User,
    }
}

/// square `status`（"active"/"pending"/"disabled"）→ 本地 [`UserStatus`]
/// （未知值回退 `Active`，不误伤可登录用户）。
fn map_square_status(status: &str) -> UserStatus {
    match status {
        "pending" => UserStatus::Pending,
        "disabled" => UserStatus::Disabled,
        _ => UserStatus::Active,
    }
}

/// 资料更新补丁。
#[derive(Debug, Deserialize)]
pub struct ProfilePatch {
    pub nickname: Option<String>,
    pub avatar: Option<String>,
    pub email: Option<String>,
}

/// 用户名规则：3-32 位字母/数字/下划线。
pub fn is_valid_username(username: &str) -> bool {
    let len = username.len();
    (3..=32).contains(&len)
        && username
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[cfg(test)]
#[path = "auth_tests.rs"]
mod tests;
