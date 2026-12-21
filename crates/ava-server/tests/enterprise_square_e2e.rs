//! ava-server 企业认证网关 ↔ ava_square 端到端冒烟：真实双进程。
//!
//! 链路：真实启动 `agent_square` 子进程（全新数据目录，注册策略切为
//! 「开放+人工审批」）与 `ava-server` 子进程（独立 `AVA_HOME`），经网关走
//! server-info、注册（202 pending）、审批前登录（403）、square 管理员审批、
//! 网关登录（影子用户签发会话）、权威源切换为 square 的完整闭环。
//!
//! square 二进制定位：`AVA_SQUARE_EXE` 环境变量优先，其次探测
//! `<workspace>/ava_square/target/{debug,release}/agent_square(.exe)`；
//! 均未找到则跳过（先在 ava_square 目录执行一次 `cargo build`）。

// 集成测试的装配辅助函数不在 `#[test]` 体内，`allow-expect-in-tests` 不覆盖，
// 这里按测试文件粒度放行（失败即断言失败）。
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// square 默认管理员（users.init_db 引导账号，口令可用环境变量覆盖，缺省 `admin`）。
const SQUARE_ADMIN_EMAIL: &str = "admin@superai.com";
const SQUARE_ADMIN_PASSWORD: &str = "admin";

/// 子进程守卫：退出时 kill 并清理临时数据目录。
struct ChildServer {
    child: Child,
    base: String,
    root: PathBuf,
}

impl Drop for ChildServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// 选一个空闲端口（bind 后立即释放）。
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

/// 服务就绪等待预算（全量并行测试时进程启动 + 建库可能显著变慢）。
const READY_TIMEOUT: Duration = Duration::from_secs(60);

/// 启动尝试次数：`free_port()` 释放到子进程真正 bind 之间端口可能被抢占，
/// 子进程随即退出；换端口重启即可自愈，不必让偶发端口竞争变成测试失败。
const SPAWN_ATTEMPTS: usize = 3;

/// 轮询 `GET url` 直到 200；子进程提前退出（端口被抢占等）或超时返回 false。
async fn wait_ready(client: &reqwest::Client, url: &str, label: &str, child: &mut Child) -> bool {
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        if let Ok(response) = client.get(url).send().await {
            if response.status().as_u16() == 200 {
                return true;
            }
        }
        if let Ok(Some(status)) = child.try_wait() {
            eprintln!("{label} 提前退出（{status}）：{url}");
            return false;
        }
        if Instant::now() >= deadline {
            eprintln!("{label} 未在 {}s 内就绪：{url}", READY_TIMEOUT.as_secs());
            return false;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// 启动子进程并等 `ready_path` 就绪；未就绪则清理数据目录、换端口重试。
async fn spawn_ready(
    label: &str,
    ready_path: &str,
    root: &Path,
    make_cmd: impl Fn(u16, &Path) -> Command,
) -> ChildServer {
    let client = reqwest::Client::new();
    for attempt in 1..=SPAWN_ATTEMPTS {
        let _ = std::fs::remove_dir_all(root);
        std::fs::create_dir_all(root).expect("create data root");
        let port = free_port();
        let mut child = make_cmd(port, root)
            .spawn()
            .unwrap_or_else(|e| panic!("spawn {label}: {e}"));
        let base = format!("http://127.0.0.1:{port}");
        if wait_ready(&client, &format!("{base}{ready_path}"), label, &mut child).await {
            return ChildServer {
                child,
                base,
                root: root.to_path_buf(),
            };
        }
        let _ = child.kill();
        let _ = child.wait();
        eprintln!("{label} 第 {attempt}/{SPAWN_ATTEMPTS} 次启动未就绪，换端口重试");
    }
    panic!("{label} 连续 {SPAWN_ATTEMPTS} 次启动未就绪（端口抢占或启动超时）");
}

/// 定位 square 可执行文件；缺失返回 None（测试跳过）。
fn locate_square_exe() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("AVA_SQUARE_EXE") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let square_target =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(r"..\..\..\ava_square\target");
    let exe_names = if cfg!(windows) {
        ["agent_square.exe"]
    } else {
        ["agent_square"]
    };
    for profile in ["debug", "release"] {
        for name in exe_names {
            let path = square_target.join(profile).join(name);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

/// 启动 square（独立临时数据目录，AVA_SQUARE_PORT 注入端口）并等就绪，
/// 返回实例与默认管理员的访问令牌。
async fn spawn_square(exe: &Path) -> (ChildServer, String) {
    let root = std::env::temp_dir().join(format!("ava_square_e2e_{}", std::process::id()));
    let server = spawn_ready(
        "agent_square",
        "/square/v1/auth/server-info",
        &root,
        |port, root| {
            std::fs::create_dir_all(root.join("data")).expect("create square data dir");
            let mut cmd = Command::new(exe);
            cmd.current_dir(root)
                .env("AVA_SQUARE_PORT", port.to_string())
                // 空库初始化未设置该变量时 square 改为随机初始口令（生产化加固），
                // 测试固定引导口令以便断言登录闭环。
                .env("AVA_SQUARE_ADMIN_PASSWORD", SQUARE_ADMIN_PASSWORD)
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            cmd
        },
    )
    .await;
    let base = server.base.clone();
    let client = reqwest::Client::new();

    // 默认管理员登录（引导账号）。
    let login = client
        .post(format!("{base}/square/v1/auth/login"))
        .json(&json!({ "email": SQUARE_ADMIN_EMAIL, "password": SQUARE_ADMIN_PASSWORD }))
        .send()
        .await
        .expect("square admin login");
    let body: Value = login.json().await.expect("admin login json");
    assert_eq!(body["status"], "success", "管理员登录失败: {body}");
    let token = body["token"].as_str().expect("admin token").to_string();
    (server, token)
}

/// 启动 ava-server（独立 AVA_HOME）并等 `/v1/health` 就绪。
async fn spawn_ava() -> ChildServer {
    let root = std::env::temp_dir().join(format!("ava_server_e2e_{}", std::process::id()));
    spawn_ready("ava-server", "/v1/health", &root, |port, root| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ava-server"));
        cmd.env("AVA_HOME", root)
            .env("AVA_SERVER_HOST", "127.0.0.1")
            .env("AVA_SERVER_PORT", port.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd
    })
    .await
}

#[tokio::test]
async fn enterprise_register_approve_login_e2e() {
    let Some(square_exe) = locate_square_exe() else {
        eprintln!(
            "跳过 enterprise_register_approve_login_e2e：未找到 agent_square 二进制。\
             请先在 ava_square 目录执行 `cargo build`，或设置 AVA_SQUARE_EXE。"
        );
        return;
    };

    let (square, admin_token) = spawn_square(&square_exe).await;
    let ava = spawn_ava().await;
    let client = reqwest::Client::new();

    // ---- 前置：ava-server 权威源缺省为 local。----
    let authority: Value = client
        .get(format!("{}/v1/auth/authority", ava.base))
        .send()
        .await
        .expect("authority")
        .json()
        .await
        .expect("authority json");
    assert_eq!(authority["authority"], "local");

    // ---- square 注册策略：开放注册 + 人工审批（回归 pending 路径）。----
    let policy = client
        .put(format!("{}/square/v1/admin/registration", square.base))
        .header("Authorization", format!("Bearer {admin_token}"))
        .json(&json!({
            "server_name": "E2E 企业广场",
            "registration_open": true,
            "auto_approve": false,
        }))
        .send()
        .await
        .expect("set registration policy");
    assert_eq!(policy.status().as_u16(), 200, "设置注册策略失败");

    // ---- 网关代理探测 server-info（匿名 + 显式 registry_url）。----
    let info: Value = client
        .get(format!("{}/v1/auth/enterprise/server-info", ava.base))
        .query(&[("registry_url", square.base.as_str())])
        .send()
        .await
        .expect("gateway server-info")
        .json()
        .await
        .expect("server-info json");
    assert_eq!(
        info["server_name"], "E2E 企业广场",
        "网关代理的 server-info 应来自 square: {info}"
    );
    assert!(info["registration"].is_object());
    assert_eq!(info["registry_url"], square.base.as_str());

    // ---- 网关注册：人工审批策略下应返回 202 pending。----
    let email = format!("e2e_{}@test.com", std::process::id());
    let phone = format!("137{:08}", std::process::id() % 100_000_000);
    let password = "e2e-password-123";
    let registered = client
        .post(format!("{}/v1/auth/enterprise/register", ava.base))
        .json(&json!({
            "registry_url": square.base,
            "email": email,
            "phone": phone,
            "password": password,
            "name": "E2E 用户",
        }))
        .send()
        .await
        .expect("gateway register");
    assert_eq!(
        registered.status().as_u16(),
        202,
        "人工审批策略下注册应 pending"
    );
    let pending: Value = registered.json().await.expect("register json");
    assert_eq!(pending["status"], "pending");

    // ---- 审批前登录：403。----
    let blocked = client
        .post(format!("{}/v1/auth/enterprise/login", ava.base))
        .json(&json!({ "registry_url": square.base, "account": email, "password": password }))
        .send()
        .await
        .expect("gateway login before approve");
    assert_eq!(blocked.status().as_u16(), 403, "待审批账号不应可登录");

    // ---- square 管理员审批：找到 pending 用户并置 active。----
    let users: Value = client
        .get(format!("{}/square/v1/admin/users", square.base))
        .header("Authorization", format!("Bearer {admin_token}"))
        .send()
        .await
        .expect("square admin list users")
        .json()
        .await
        .expect("users json");
    let user_id = users["users"]
        .as_array()
        .expect("users array")
        .iter()
        .find(|user| user["email"] == email.as_str())
        .and_then(|user| user["id"].as_str())
        .expect("pending user should be listed")
        .to_string();
    let approved = client
        .post(format!("{}/square/v1/admin/users/{user_id}", square.base))
        .header("Authorization", format!("Bearer {admin_token}"))
        .json(&json!({ "status": "active" }))
        .send()
        .await
        .expect("approve user");
    assert_eq!(
        approved.status().as_u16(),
        200,
        "审批失败: {}",
        approved.text().await.unwrap_or_default()
    );

    // ---- 审批后网关登录：200 + 影子用户会话。----
    let session = client
        .post(format!("{}/v1/auth/enterprise/login", ava.base))
        .json(&json!({ "registry_url": square.base, "account": email, "password": password }))
        .send()
        .await
        .expect("gateway login after approve");
    assert_eq!(session.status().as_u16(), 200, "审批后应可登录");
    let session: Value = session.json().await.expect("login json");
    let token = session["token"].as_str().expect("session token");
    assert!(!token.is_empty());
    assert_eq!(
        session["user"]["email"],
        email.as_str(),
        "影子用户应携带企业邮箱"
    );

    // ---- 企业登录成功后权威源切换并落盘：匿名 authority 应变为 square。----
    let authority: Value = client
        .get(format!("{}/v1/auth/authority", ava.base))
        .send()
        .await
        .expect("authority after enterprise login")
        .json()
        .await
        .expect("authority json");
    assert_eq!(
        authority["authority"], "square",
        "企业登录后应切换权威源: {authority}"
    );
    assert_eq!(authority["registry_url"], square.base.as_str());
}
