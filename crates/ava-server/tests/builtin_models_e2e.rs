//! ava-server 内置模型注入（Phase 2）端到端冒烟：真实双进程。
//!
//! 链路：真实启动 `agent_square` 子进程（管理员预置 chat + embedding 模型并
//! 设默认）与 `ava-server` 子进程（独立 `AVA_HOME`），经网关走注册（202
//! pending）、square 管理员审批、企业登录闭环，验证：
//! - 登录响应 `model_sync == "ok"`（A3 接线 + 失败降级上报）；
//! - `GET /v1/models` 注入结果：仅 chat 条目注入（embedding 被 kind 过滤）、
//!   builtin 记录全字段、square 行动态端口 base_url（D11）、secrets 组键
//!   `provider:square`（D9）、默认策略首注入写入（D12）；
//! - 二次登录幂等（不增行）且用户已选策略不被覆盖；
//! - A8/D13 builtin 行只读四类 403（builtin 组内新增 / PATCH / DELETE 模型行
//!   / square 密钥端点）与 custom 行 CRUD 回归。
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
async fn spawn_square(exe: &PathBuf) -> (ChildServer, String) {
    let root = std::env::temp_dir().join(format!("ava_builtin_e2e_square_{}", std::process::id()));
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
    // 管理员登录拿令牌。
    let login = reqwest::Client::new()
        .post(format!("{}/square/v1/auth/login", server.base))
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
    let root = std::env::temp_dir().join(format!("ava_builtin_e2e_server_{}", std::process::id()));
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

/// square 管理员预置：chat 全字段模型 + embedding 模型（供 kind 过滤断言），
/// 并把 chat 模型设为广场默认（D12 默认策略数据源）。
async fn seed_square_models(client: &reqwest::Client, square_base: &str, admin_token: &str) {
    let auth = format!("Bearer {admin_token}");
    let chat = client
        .post(format!("{square_base}/square/v1/gateway/models"))
        .header("Authorization", &auth)
        .json(&json!({
            "model_id": "Qwen3.8-27B",
            "display_name": "Qwen3.8（27B）",
            "description": "企业内置对话模型",
            "kind": "chat",
            "base_url": "http://127.0.0.1:9/v1",
            "api_key": "sk-e2e-upstream",
            "upstream_model": "Qwen3.8-27B",
            "context_window_input": 131072,
            "reasoning": true,
            "capabilities": {
                "tools": true, "vision": true, "pdf": false,
                "parallel_tool_calls": true, "streaming": true, "max_tool_rounds": 20
            },
            "input_modalities": ["text", "image"],
            "output_modalities": ["text"],
        }))
        .send()
        .await
        .expect("square create chat model");
    assert_eq!(chat.status().as_u16(), 200, "square 建 chat 模型失败");
    let body: Value = chat.json().await.expect("create chat json");
    assert_eq!(
        body["status"], "success",
        "square 建 chat 模型应成功: {body}"
    );

    let embedding = client
        .post(format!("{square_base}/square/v1/gateway/models"))
        .header("Authorization", &auth)
        .json(&json!({
            "model_id": "Emb-1",
            "display_name": "向量模型",
            "kind": "embedding",
            "base_url": "http://127.0.0.1:9/v1",
            "api_key": "sk-e2e-upstream",
        }))
        .send()
        .await
        .expect("square create embedding model");
    assert_eq!(
        embedding.status().as_u16(),
        200,
        "square 建 embedding 模型失败"
    );

    let default = client
        .post(format!(
            "{square_base}/square/v1/gateway/models/Qwen3.8-27B/default"
        ))
        .header("Authorization", &auth)
        .json(&json!({}))
        .send()
        .await
        .expect("square set default model");
    assert_eq!(
        default.status().as_u16(),
        200,
        "square 设默认模型失败: {}",
        default.text().await.unwrap_or_default()
    );
}

#[tokio::test]
async fn builtin_models_injection_and_readonly_guard_e2e() {
    let Some(square_exe) = locate_square_exe() else {
        eprintln!(
            "跳过 builtin_models_injection_and_readonly_guard_e2e：未找到 agent_square 二进制。\
             请先在 ava_square 目录执行 `cargo build`，或设置 AVA_SQUARE_EXE。"
        );
        return;
    };

    let (square, admin_token) = spawn_square(&square_exe).await;
    let client = reqwest::Client::new();
    seed_square_models(&client, &square.base, &admin_token).await;

    let ava = spawn_ava().await;

    // ---- square 注册策略：开放注册 + 人工审批（复用企业认证 e2e 闭环）。----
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

    // ---- square 管理员审批：pending 用户置 active。----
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

    // ---- 首次企业登录：model_sync == "ok"（注入成功随登录响应上报）。----
    let session1 = client
        .post(format!("{}/v1/auth/enterprise/login", ava.base))
        .json(&json!({ "registry_url": square.base, "account": email, "password": password }))
        .send()
        .await
        .expect("first enterprise login");
    assert_eq!(session1.status().as_u16(), 200, "审批后应可登录");
    let session1: Value = session1.json().await.expect("login json");
    assert_eq!(
        session1["model_sync"], "ok",
        "登录响应应上报内置模型注入成功: {session1}"
    );
    let token = session1["token"]
        .as_str()
        .expect("session token")
        .to_string();

    // ---- 注入结果断言：GET /v1/models。----
    let catalog: Value = client
        .get(format!("{}/v1/models", ava.base))
        .header("x-ava-token", token.as_str())
        .send()
        .await
        .expect("list models")
        .json()
        .await
        .expect("list models json");
    let models = catalog["models"].as_array().expect("models array");
    let builtin: Vec<&Value> = models.iter().filter(|m| m["source"] == "builtin").collect();
    assert_eq!(
        builtin.len(),
        1,
        "仅 chat 条目注入（embedding 应被 kind 过滤）: {catalog}"
    );
    let rec = builtin[0];
    assert_eq!(rec["id"], "square:Qwen3.8-27B");
    assert_eq!(rec["kind"], "chat");
    assert_eq!(rec["enabled"], true);
    assert_eq!(rec["provider_builtin"], true);
    assert_eq!(rec["display_name"], "Qwen3.8（27B）");
    assert_eq!(rec["context_window"], 131072);
    assert_eq!(rec["capabilities"]["tools"], true);
    assert_eq!(rec["capabilities"]["vision"], true);

    // D11：square 行 base_url = 动态端口网关地址；builtin 记录回继承。
    let ava_port: u16 = ava
        .base
        .rsplit(':')
        .next()
        .expect("ava port")
        .parse()
        .expect("parse port");
    let expected_gw = format!("http://127.0.0.1:{ava_port}/square-gw/v1");
    assert_eq!(rec["effective"]["base_url"], expected_gw);

    // D9：providers[] 含 square 行 + has_key（登录写入 provider:square 组键）。
    let square_row = catalog["providers"]
        .as_array()
        .expect("providers array")
        .iter()
        .find(|p| p["name"] == "square")
        .expect("square provider row 应存在");
    assert_eq!(square_row["base_url"], expected_gw);
    assert_eq!(
        square_row["has_key"], true,
        "登录应写入 provider:square 组键: {square_row}"
    );

    // D12：策略表为空 + 广场默认属 chat 条目 → 首注入写入默认策略。
    assert_eq!(catalog["policy"]["conversation"], "square:Qwen3.8-27B");
    assert_eq!(catalog["default_model"], "square:Qwen3.8-27B");

    // ---- custom 供应商 + 模型（回归基线）：非 builtin 行 CRUD 正常。----
    let created_provider = client
        .post(format!("{}/v1/providers", ava.base))
        .header("x-ava-token", token.as_str())
        .json(&json!({
            "name": "myprov",
            "base_url": "http://127.0.0.1:9/v1",
            "api_key": "sk-custom"
        }))
        .send()
        .await
        .expect("create custom provider");
    assert_eq!(
        created_provider.status().as_u16(),
        201,
        "创建 custom 供应商失败: {}",
        created_provider.text().await.unwrap_or_default()
    );
    let created_model = client
        .post(format!("{}/v1/models", ava.base))
        .header("x-ava-token", token.as_str())
        .json(&json!({
            "provider_name": "myprov",
            "model_id": "my-model",
            "display_name": "My Model",
            "api_key": "sk-custom"
        }))
        .send()
        .await
        .expect("create custom model");
    assert_eq!(
        created_model.status().as_u16(),
        201,
        "创建 custom 模型失败: {}",
        created_model.text().await.unwrap_or_default()
    );

    // 用户把对话默认选为 custom 模型（D12：后续注入不得覆盖）。
    let policy = client
        .put(format!("{}/v1/model-policy", ava.base))
        .header("x-ava-token", token.as_str())
        .json(&json!({ "scene": "conversation", "model_id": "myprov:my-model" }))
        .send()
        .await
        .expect("set model policy");
    assert_eq!(
        policy.status().as_u16(),
        200,
        "设置默认模型策略失败: {}",
        policy.text().await.unwrap_or_default()
    );

    // ---- 二次登录：注入幂等（不增行）+ 用户已选策略不被覆盖。----
    let session2 = client
        .post(format!("{}/v1/auth/enterprise/login", ava.base))
        .json(&json!({ "registry_url": square.base, "account": email, "password": password }))
        .send()
        .await
        .expect("second enterprise login");
    assert_eq!(session2.status().as_u16(), 200);
    let session2: Value = session2.json().await.expect("second login json");
    assert_eq!(
        session2["model_sync"], "ok",
        "重登注入应幂等成功: {session2}"
    );
    let token2 = session2["token"].as_str().expect("token2").to_string();

    let catalog2: Value = client
        .get(format!("{}/v1/models", ava.base))
        .header("x-ava-token", token2.as_str())
        .send()
        .await
        .expect("list models 2")
        .json()
        .await
        .expect("list models 2 json");
    let models2 = catalog2["models"].as_array().expect("models array 2");
    assert_eq!(
        models2.iter().filter(|m| m["source"] == "builtin").count(),
        1,
        "重复注入不应增行: {catalog2}"
    );
    assert!(
        models2.iter().any(|m| m["id"] == "myprov:my-model"),
        "custom 行应保留: {catalog2}"
    );
    assert_eq!(
        catalog2["policy"]["conversation"], "myprov:my-model",
        "用户已选策略不得被注入覆盖（D12）: {catalog2}"
    );
    assert_eq!(catalog2["default_model"], "myprov:my-model");

    // ---- A8/D13：builtin 行只读四类 403。----
    // 1) builtin 供应商组内新增模型 → 403。
    let forbidden_create = client
        .post(format!("{}/v1/models", ava.base))
        .header("x-ava-token", token2.as_str())
        .json(&json!({ "provider_name": "square", "model_id": "hack" }))
        .send()
        .await
        .expect("create on builtin provider");
    assert_eq!(
        forbidden_create.status().as_u16(),
        403,
        "builtin 供应商组内新增模型应 403"
    );
    assert!(
        forbidden_create
            .text()
            .await
            .unwrap_or_default()
            .contains("平台内置"),
        "403 文案应说明平台内置"
    );

    // 2) PATCH builtin 模型行 → 403。
    let forbidden_patch = client
        .patch(format!("{}/v1/models/square:Qwen3.8-27B", ava.base))
        .header("x-ava-token", token2.as_str())
        .json(&json!({ "display_name": "hack" }))
        .send()
        .await
        .expect("patch builtin model");
    assert_eq!(
        forbidden_patch.status().as_u16(),
        403,
        "PATCH builtin 模型应 403"
    );
    assert!(
        forbidden_patch
            .text()
            .await
            .unwrap_or_default()
            .contains("平台内置"),
        "403 文案应说明平台内置"
    );

    // 3) DELETE builtin 模型行 → 403。
    let forbidden_delete = client
        .delete(format!("{}/v1/models/square:Qwen3.8-27B", ava.base))
        .header("x-ava-token", token2.as_str())
        .send()
        .await
        .expect("delete builtin model");
    assert_eq!(
        forbidden_delete.status().as_u16(),
        403,
        "DELETE builtin 模型应 403"
    );
    assert!(
        forbidden_delete
            .text()
            .await
            .unwrap_or_default()
            .contains("平台内置"),
        "403 文案应说明平台内置"
    );

    // 4) square 密钥端点 → 403（代理身份由登录闭环管理，禁止手改）。
    let forbidden_key = client
        .put(format!("{}/v1/providers/square/key", ava.base))
        .header("x-ava-token", token2.as_str())
        .json(&json!({ "api_key": "evil" }))
        .send()
        .await
        .expect("patch square key");
    assert_eq!(
        forbidden_key.status().as_u16(),
        403,
        "square 密钥端点应 403"
    );
    assert!(
        forbidden_key
            .text()
            .await
            .unwrap_or_default()
            .contains("平台内置"),
        "403 文案应说明平台内置"
    );

    // ---- custom 行回归：PATCH / DELETE 正常。----
    let patched = client
        .patch(format!("{}/v1/models/myprov:my-model", ava.base))
        .header("x-ava-token", token2.as_str())
        .json(&json!({ "display_name": "My Model v2" }))
        .send()
        .await
        .expect("patch custom model");
    assert_eq!(
        patched.status().as_u16(),
        200,
        "custom 模型 PATCH 应回归通过: {}",
        patched.text().await.unwrap_or_default()
    );
    let deleted = client
        .delete(format!("{}/v1/models/myprov:my-model", ava.base))
        .header("x-ava-token", token2.as_str())
        .send()
        .await
        .expect("delete custom model");
    assert_eq!(
        deleted.status().as_u16(),
        200,
        "custom 模型 DELETE 应回归通过"
    );
}
