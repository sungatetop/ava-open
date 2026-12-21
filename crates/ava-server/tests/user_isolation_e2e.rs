//! 用户级数据隔离端到端验收（阶段五）：真实启动 `ava-server` 子进程（独立临时
//! `AVA_HOME`），验证双账号隔离闭环——A 注册并落数据（含首条消息触发 pending
//! 会话转正落盘）→ 登出 → 未登录数据端点 401（fail-closed）→ B 登录仅自身分区
//! （P5 起登录即装配 `projects/_butler` 常驻会话）→ A 登回原会话恢复，并断言磁盘
//! 分区落点（`users/<user_id>/projects/<hash>/<sessionId>.jsonl`）。
//!
//! 运行：`cargo test -p ava-server --test user_isolation_e2e`
//! （无需 LLM 可达：provider 指向不可达地址，仅验证落盘与隔离，不标记 ignored）

// 集成测试的装配辅助函数不在 `#[test]` 体内，`allow-expect-in-tests` 不覆盖，
// 这里按测试文件粒度放行（失败即断言失败）。
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// 测试账号口令（≥ 8 字符即可，无复杂度要求）。
const PASSWORD: &str = "iso-pass-1234";

/// 子进程守卫：退出时 kill 并清理临时数据目录与工作空间。
struct ChildServer {
    child: Child,
    base: String,
    root: PathBuf,
    ws: PathBuf,
}

impl Drop for ChildServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.root);
        let _ = std::fs::remove_dir_all(&self.ws);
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

/// 启动 ava-server（独立临时 AVA_HOME + 独占工作空间目录）并等 `/v1/health` 就绪；
/// 未就绪则清理目录、换端口重试。
async fn spawn_server() -> ChildServer {
    let tag = format!("{}_{}", std::process::id(), free_port());
    let root = std::env::temp_dir().join(format!("ava_iso_home_{tag}"));
    let ws = std::env::temp_dir().join(format!("ava_iso_ws_{tag}"));
    let client = reqwest::Client::new();
    for attempt in 1..=SPAWN_ATTEMPTS {
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&root).expect("create ava home");
        std::fs::create_dir_all(&ws).expect("create workspace");
        let port = free_port();
        let mut child = Command::new(env!("CARGO_BIN_EXE_ava-server"))
            .env("AVA_HOME", &root)
            .env("AVA_SERVER_HOST", "127.0.0.1")
            .env("AVA_SERVER_PORT", port.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn ava-server");
        let base = format!("http://127.0.0.1:{port}");
        if wait_ready(&client, &format!("{base}/v1/health"), "ava-server", &mut child).await {
            return ChildServer {
                child,
                base,
                root,
                ws,
            };
        }
        let _ = child.kill();
        let _ = child.wait();
        eprintln!("ava-server 第 {attempt}/{SPAWN_ATTEMPTS} 次启动未就绪，换端口重试");
    }
    panic!("ava-server 连续 {SPAWN_ATTEMPTS} 次启动未就绪（端口抢占或启动超时）");
}

/// 注册账号，返回 (token, user_id)。
async fn register(client: &reqwest::Client, base: &str, username: &str) -> (String, String) {
    let res = client
        .post(format!("{base}/v1/auth/register"))
        .json(&json!({ "username": username, "password": PASSWORD }))
        .send()
        .await
        .expect("register request");
    let status = res.status();
    let body: Value = res.json().await.expect("register json");
    assert_eq!(status.as_u16(), 200, "注册 {username} 失败: {body}");
    let token = body["token"].as_str().expect("token").to_string();
    let user_id = body["user"]["id"].as_str().expect("user id").to_string();
    (token, user_id)
}

/// 带 Bearer 的 GET 并断言 200，返回 JSON。
async fn get_json(client: &reqwest::Client, url: &str, token: &str) -> Value {
    let res = client
        .get(url)
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("get request");
    let status = res.status();
    let body: Value = res.json().await.expect("json body");
    assert_eq!(status.as_u16(), 200, "GET {url} 失败: {body}");
    body
}

/// 在目录内递归查找 `<session_id>.jsonl`（会话落盘文件）。
fn contains_session_file(dir: &Path, session_id: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if path
                .file_name()
                .is_some_and(|n| n.to_string_lossy() == format!("{session_id}.jsonl"))
            {
                return true;
            }
        } else if contains_session_file(&path, session_id) {
            return true;
        }
    }
    false
}

#[tokio::test]
async fn user_data_isolation_ab_accounts() {
    let server = spawn_server().await;
    let base = server.base.clone();
    let client = reqwest::Client::new();
    let ws_path = server.ws.to_string_lossy().into_owned();

    // ---- 1. A 注册并落数据：配置 provider/默认模型 → 注册工作空间 → 创建会话 ----
    let (token_a, id_a) = register(&client, &base, "iso_user_a").await;
    let auth_a =
        |req: reqwest::RequestBuilder| req.header("Authorization", format!("Bearer {token_a}"));
    // create_chat 装配依赖默认模型路由（新用户分区 providers 为空会装配失败），
    // 经真实 API 为 A 配置最小 provider 链（无需 LLM 可达，仅注册路由）。
    let prov = auth_a(client.post(format!("{base}/v1/providers")))
        // provider 指向本服务器上的 404 路径：chat 请求立即失败（秒级收尾），
        // 回合以 Error 结束后 busy 清空，登出守卫放行（不必等 20s 连接超时）。
        .json(&json!({ "name": "local", "base_url": format!("{base}/__unreachable__"), "api_key": "test-key" }))
        .send()
        .await
        .expect("create provider");
    assert_eq!(
        prov.status().as_u16(),
        201,
        "A 创建 provider 失败: {}",
        prov.text().await.unwrap_or_default()
    );
    let model = auth_a(client.post(format!("{base}/v1/models")))
        .json(&json!({ "provider_name": "local", "model_id": "test-model" }))
        .send()
        .await
        .expect("create model");
    assert_eq!(
        model.status().as_u16(),
        201,
        "A 创建模型失败: {}",
        model.text().await.unwrap_or_default()
    );
    let default = auth_a(client.post(format!("{base}/v1/models/default")))
        .json(&json!({ "model": "local:test-model" }))
        .send()
        .await
        .expect("set default model");
    assert_eq!(
        default.status().as_u16(),
        200,
        "A 设置默认模型失败: {}",
        default.text().await.unwrap_or_default()
    );
    let ws_res = auth_a(client.post(format!("{base}/v1/workspaces")))
        .json(&json!({ "path": ws_path }))
        .send()
        .await
        .expect("register workspace");
    assert_eq!(ws_res.status().as_u16(), 200, "A 注册工作空间失败");
    let sess_res = auth_a(client.post(format!("{base}/v1/sessions")))
        .json(&json!({ "workspace_path": ws_path, "title": "A 的会话" }))
        .send()
        .await
        .expect("create session");
    let sess_status = sess_res.status();
    let sess_body = sess_res.text().await.expect("session body");
    assert_eq!(sess_status.as_u16(), 200, "A 创建会话失败: {sess_body}");
    let session: Value = serde_json::from_str(&sess_body).expect("session json");
    let session_id = session["id"].as_str().expect("session id").to_string();
    // 发送首条消息触发 pending 会话转正（SessionMaterialization::OnFirstSend）：
    // meta 与 transcript jsonl 落 A 分区；provider 不可达仅让本回合报错，不影响落盘。
    let send_res = auth_a(client.post(format!("{base}/v1/sessions/{session_id}/send")))
        .json(&json!({ "text": "你好" }))
        .send()
        .await
        .expect("send first message");
    assert_eq!(
        send_res.status().as_u16(),
        200,
        "A 发送首条消息失败: {}",
        send_res.text().await.unwrap_or_default()
    );

    // ---- 2. A 登出：token 失效（运行中登出被守卫拒绝 → 轮询等回合收尾）----
    let logout_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let logout_a = client
            .post(format!("{base}/v1/auth/logout"))
            .header("Authorization", format!("Bearer {token_a}"))
            .send()
            .await
            .expect("logout a");
        let status = logout_a.status().as_u16();
        if status == 200 {
            break;
        }
        assert!(
            status == 409 && Instant::now() < logout_deadline,
            "A 登出失败（非 409 运行中守卫或超时）: {status}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let me_a = client
        .get(format!("{base}/v1/auth/me"))
        .header("Authorization", format!("Bearer {token_a}"))
        .send()
        .await
        .expect("me with revoked token");
    assert_eq!(me_a.status().as_u16(), 401, "登出后旧 token 应失效");

    // ---- 3. 未登录 fail-closed（D4）：数据端点 401，health/auth 通道放行 ----
    for path in ["/v1/sessions", "/v1/workspaces"] {
        let res = client
            .get(format!("{base}{path}"))
            .send()
            .await
            .expect("no-token get");
        assert_eq!(res.status().as_u16(), 401, "未登录访问 {path} 应 401");
    }
    let health = client
        .get(format!("{base}/v1/health"))
        .send()
        .await
        .expect("health");
    assert_eq!(health.status().as_u16(), 200, "health 应无需登录");
    let authority = client
        .get(format!("{base}/v1/auth/authority"))
        .send()
        .await
        .expect("authority");
    assert_ne!(authority.status().as_u16(), 401, "auth 通道应免登录放行");

    // ---- 4. B 注册/登录：会话与工作空间均为空 ----
    let (token_b, id_b) = register(&client, &base, "iso_user_b").await;
    let sessions_b = get_json(&client, &format!("{base}/v1/sessions"), &token_b).await;
    assert_eq!(
        sessions_b.as_array().map(Vec::len),
        Some(0),
        "B 登录后会话列表应为空: {sessions_b}"
    );
    let workspaces_b = get_json(&client, &format!("{base}/v1/workspaces"), &token_b).await;
    assert_eq!(
        workspaces_b.as_array().map(Vec::len),
        Some(0),
        "B 登录后工作空间列表应为空: {workspaces_b}"
    );

    // ---- 5. 磁盘分区断言：A 分区落会话文件，B 分区无 projects 数据 ----
    let users_root = server.root.join("users");
    let accounts_raw =
        std::fs::read_to_string(users_root.join("accounts.json")).expect("accounts.json");
    let accounts: Vec<Value> = serde_json::from_str(&accounts_raw).expect("accounts parse");
    let find_user = |name: &str| {
        accounts
            .iter()
            .find(|u| u["username"].as_str() == Some(name))
            .map(|u| u["id"].as_str().expect("user id").to_string())
    };
    assert_eq!(
        find_user("iso_user_a").as_deref(),
        Some(id_a.as_str()),
        "accounts.json 应含账号 A"
    );
    assert_eq!(
        find_user("iso_user_b").as_deref(),
        Some(id_b.as_str()),
        "accounts.json 应含账号 B"
    );
    let a_partition = users_root.join(&id_a);
    let b_partition = users_root.join(&id_b);
    // 等 pending 转正落盘（transcript 异步落 A 分区，轮询至文件出现）。
    let deadline = Instant::now() + Duration::from_secs(10);
    while !contains_session_file(&a_partition.join("projects"), &session_id) {
        assert!(
            Instant::now() < deadline,
            "A 分区未在 10s 内落会话文件 {session_id}.jsonl"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        !contains_session_file(&b_partition.join("projects"), &session_id),
        "B 分区不应含 A 的会话文件 {session_id}.jsonl"
    );
    // P5 起登录即装配 butler 常驻会话（`projects/_butler/<butlerId>.jsonl`），
    // 属 B 自身的合法数据；除 `_butler` 外不应出现任何 A 的项目目录。
    if let Ok(entries) = std::fs::read_dir(b_partition.join("projects")) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert_eq!(name, "_butler", "B 分区不应有非自身项目目录: {name}");
        }
    }

    // ---- 6. B 登出 → A 登回：原会话与工作空间恢复 ----
    let logout_b = client
        .post(format!("{base}/v1/auth/logout"))
        .header("Authorization", format!("Bearer {token_b}"))
        .send()
        .await
        .expect("logout b");
    assert_eq!(logout_b.status().as_u16(), 200, "B 登出失败");
    let login_a = client
        .post(format!("{base}/v1/auth/login"))
        .json(&json!({ "username": "iso_user_a", "password": PASSWORD }))
        .send()
        .await
        .expect("login a again");
    assert_eq!(login_a.status().as_u16(), 200, "A 登回失败");
    let body: Value = login_a.json().await.expect("login json");
    let token_a2 = body["token"].as_str().expect("token").to_string();
    let sessions_a = get_json(&client, &format!("{base}/v1/sessions"), &token_a2).await;
    let arr = sessions_a.as_array().expect("sessions array");
    assert_eq!(arr.len(), 1, "A 登回后会话应恢复: {sessions_a}");
    assert_eq!(
        arr[0]["id"].as_str(),
        Some(session_id.as_str()),
        "A 登回后原会话应恢复"
    );
    let workspaces_a = get_json(&client, &format!("{base}/v1/workspaces"), &token_a2).await;
    let ws_arr = workspaces_a.as_array().expect("workspaces array");
    assert_eq!(ws_arr.len(), 1, "A 登回后工作空间应恢复: {workspaces_a}");
}
