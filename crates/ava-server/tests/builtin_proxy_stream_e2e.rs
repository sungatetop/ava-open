//! ava-server 内置模型代理（Phase 3 / P3-2）端到端冒烟：真实双进程 + 假上游。
//!
//! 链路（方案 §3.7 A7 用例 3）：假上游 axum 服务回放 3 帧 SSE + `[DONE]`；
//! 真实启动 `agent_square`（chat 模型上游指向假上游）与 `ava-server`（独立
//! `AVA_HOME`），经注册 / 审批 / 企业登录闭环后验证：
//! - 流式透传：POST `/square-gw/v1/chat/completions`（stream=true）→ 200 +
//!   `text/event-stream`，data 帧序与假上游回放逐帧一致（A4 字节流透传）；
//!   square 以模型 api_key 调上游（请求改写生效）；
//! - square 记账：usage 帧经 square 旁路解析落 usage_logs（status=ok、JWT
//!   直调归 `jwt-direct` 哨兵、token 数与帧内 usage 一致）；
//! - D7 401：square JWT 候选失效（写入非法 token）→ 401 信封
//!   `square_token_expired`。
//!
//! square 二进制定位同 `builtin_models_e2e.rs`：`AVA_SQUARE_EXE` 优先，其次
//! 探测 `<workspace>/ava_square/target/{debug,release}/agent_square(.exe)`；
//! 均未找到则跳过。

// 集成测试的装配辅助函数不在 `#[test]` 体内，`allow-expect-in-tests` 不覆盖，
// 这里按测试文件粒度放行（失败即断言失败）。
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::{header::AUTHORIZATION, header::CONTENT_TYPE, HeaderMap};
use axum::response::IntoResponse;
use axum::{Json, Router};
use serde_json::{json, Value};

/// square 默认管理员（users.init_db 引导账号，口令可用环境变量覆盖，缺省 `admin`）。
const SQUARE_ADMIN_EMAIL: &str = "admin@superai.com";
const SQUARE_ADMIN_PASSWORD: &str = "admin";

/// ava 分区密钥库中 square 用户令牌的组键前缀（企业登录写入，A4 代理收集）。
const SQUARE_TOKEN_KEY_PREFIX: &str = "square:user_token:";

/// 假上游回放的 SSE data 帧（帧 3 携带 usage，供 square 旁路记账断言）。
const SSE_FRAMES: [&str; 3] = [
    r#"{"id":"chatcmpl-e2e","object":"chat.completion.chunk","created":1700000000,"model":"Qwen3.8-27B","choices":[{"index":0,"delta":{"role":"assistant","content":""}}]}"#,
    r#"{"id":"chatcmpl-e2e","object":"chat.completion.chunk","created":1700000000,"model":"Qwen3.8-27B","choices":[{"index":0,"delta":{"content":"你好，内置模型"}}]}"#,
    r#"{"id":"chatcmpl-e2e","object":"chat.completion.chunk","created":1700000000,"model":"Qwen3.8-27B","choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}"#,
];

/// 假上游捕获的一次调用（鉴权头 + 改写后的 model，供请求改写断言）。
#[derive(Debug, Clone)]
struct CapturedCall {
    authorization: String,
    model: String,
}

type CapturedCalls = Arc<Mutex<Vec<CapturedCall>>>;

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

/// 启动假上游：回放固定 SSE 帧 + 捕获调用（鉴权头 / model），返回地址与捕获器。
async fn spawn_fake_upstream() -> (String, CapturedCalls) {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind fake upstream");
    let base = format!(
        "http://{}",
        listener.local_addr().expect("fake upstream addr")
    );
    let calls: CapturedCalls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    let app = Router::new()
        .route(
            "/v1/chat/completions",
            axum::routing::post(
                move |_state: State<CapturedCalls>, headers: HeaderMap, Json(body): Json<Value>| {
                    let captured = Arc::clone(&captured);
                    async move {
                        captured.lock().expect("captured lock").push(CapturedCall {
                            authorization: headers
                                .get(AUTHORIZATION)
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or_default()
                                .to_string(),
                            model: body
                                .get("model")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string(),
                        });
                        let mut sse = String::new();
                        for frame in SSE_FRAMES {
                            sse.push_str(&format!("data: {frame}\n\n"));
                        }
                        sse.push_str("data: [DONE]\n\n");
                        ([(CONTENT_TYPE, "text/event-stream")], sse).into_response()
                    }
                },
            ),
        )
        .with_state(Arc::clone(&calls));
    tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("serve fake upstream")
    });
    (base, calls)
}

/// 启动 square（独立临时数据目录，AVA_SQUARE_PORT 注入端口）并等就绪，
/// 返回实例与默认管理员的访问令牌。
async fn spawn_square(exe: &PathBuf) -> (ChildServer, String) {
    let root = std::env::temp_dir().join(format!("ava_proxy_e2e_square_{}", std::process::id()));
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
    let root = std::env::temp_dir().join(format!("ava_proxy_e2e_server_{}", std::process::id()));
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

/// square 管理员预置：chat 模型（上游指向假上游）并设为广场默认。
async fn seed_square_models(
    client: &reqwest::Client,
    square_base: &str,
    admin_token: &str,
    upstream_base: &str,
) {
    let auth = format!("Bearer {admin_token}");
    let chat = client
        .post(format!("{square_base}/square/v1/gateway/models"))
        .header("Authorization", &auth)
        .json(&json!({
            "model_id": "Qwen3.8-27B",
            "display_name": "Qwen3.8（27B）",
            "description": "企业内置对话模型",
            "kind": "chat",
            "base_url": format!("{upstream_base}/v1"),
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
    let body: Value = chat.json().await.expect("create chat json");
    assert_eq!(
        body["status"], "success",
        "square 建 chat 模型应成功: {body}"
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

/// 注册（202 pending）→ 管理员审批 → 企业登录，返回 ava 会话令牌与 square 用户 id。
async fn register_approve_login(
    client: &reqwest::Client,
    square_base: &str,
    admin_token: &str,
    ava_base: &str,
) -> (String, String) {
    let policy = client
        .put(format!("{square_base}/square/v1/admin/registration"))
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

    let email = format!("e2e_proxy_{}@test.com", std::process::id());
    let phone = format!("138{:08}", std::process::id() % 100_000_000);
    let password = "e2e-password-123";
    let registered = client
        .post(format!("{ava_base}/v1/auth/enterprise/register"))
        .json(&json!({
            "registry_url": square_base,
            "email": email,
            "phone": phone,
            "password": password,
            "name": "E2E 代理用户",
        }))
        .send()
        .await
        .expect("gateway register");
    assert_eq!(
        registered.status().as_u16(),
        202,
        "人工审批策略下注册应 pending"
    );

    let users: Value = client
        .get(format!("{square_base}/square/v1/admin/users"))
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
        .post(format!("{square_base}/square/v1/admin/users/{user_id}"))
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

    let session = client
        .post(format!("{ava_base}/v1/auth/enterprise/login"))
        .json(&json!({ "registry_url": square_base, "account": email, "password": password }))
        .send()
        .await
        .expect("enterprise login");
    assert_eq!(session.status().as_u16(), 200, "审批后应可登录");
    let session: Value = session.json().await.expect("login json");
    assert_eq!(
        session["model_sync"], "ok",
        "登录响应应上报内置模型注入成功: {session}"
    );
    let token = session["token"]
        .as_str()
        .expect("session token")
        .to_string();
    (token, user_id)
}

/// 从 SSE 文本提取 data payload 行（保序，丢弃空行与非 data 行）。
fn sse_data_payloads(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.strip_prefix("data: ").map(str::trim).map(String::from))
        .filter(|payload| !payload.is_empty())
        .collect()
}

/// 轮询 square usage-logs（管理员）直到出现该用户的记账记录（10s 超时）——
/// 流式记账在旁路任务中于流结束后异步写入，读完响应体不保证已落库。
async fn wait_usage_log(
    client: &reqwest::Client,
    square_base: &str,
    admin_token: &str,
    user_id: &str,
) -> Value {
    let auth = format!("Bearer {admin_token}");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let resp = client
            .get(format!("{square_base}/square/v1/gateway/usage-logs"))
            .header("Authorization", &auth)
            .query(&[("model_id", "Qwen3.8-27B"), ("user_id", user_id)])
            .send()
            .await
            .expect("query usage logs");
        let body: Value = resp.json().await.expect("usage logs json");
        assert_eq!(body["status"], "success", "usage-logs 查询应成功: {body}");
        if let Some(log) = body["data"]["logs"]
            .as_array()
            .and_then(|logs| logs.iter().find(|log| log["user_id"] == user_id))
        {
            return log.clone();
        }
        assert!(
            Instant::now() < deadline,
            "usage_logs 未在 10s 内出现记账记录: {body}"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[tokio::test]
async fn builtin_proxy_stream_accounting_and_401_e2e() {
    let Some(square_exe) = locate_square_exe() else {
        eprintln!(
            "跳过 builtin_proxy_stream_accounting_and_401_e2e：未找到 agent_square 二进制。\
             请先在 ava_square 目录执行 `cargo build`，或设置 AVA_SQUARE_EXE。"
        );
        return;
    };

    let (upstream_base, upstream_calls) = spawn_fake_upstream().await;
    let (square, admin_token) = spawn_square(&square_exe).await;
    let client = reqwest::Client::new();
    seed_square_models(&client, &square.base, &admin_token, &upstream_base).await;

    let ava = spawn_ava().await;
    let (token, user_id) =
        register_approve_login(&client, &square.base, &admin_token, &ava.base).await;

    // 前置 sanity：注入成功后才能走代理。
    let catalog: Value = client
        .get(format!("{}/v1/models", ava.base))
        .header("x-ava-token", token.as_str())
        .send()
        .await
        .expect("list models")
        .json()
        .await
        .expect("list models json");
    assert_eq!(
        catalog["models"]
            .as_array()
            .expect("models array")
            .iter()
            .filter(|m| m["source"] == "builtin")
            .count(),
        1,
        "内置模型应已注入: {catalog}"
    );

    // ---- 场景 1：流式透传（A7 用例 3 断言点 1）。----
    let resp = client
        .post(format!("{}/square-gw/v1/chat/completions", ava.base))
        .header("x-ava-token", token.as_str())
        .json(&json!({
            "model": "Qwen3.8-27B",
            "stream": true,
            "messages": [{ "role": "user", "content": "打个招呼" }],
        }))
        .send()
        .await
        .expect("proxy stream call");
    assert_eq!(
        resp.status().as_u16(),
        200,
        "流式代理应 200: {}",
        resp.status()
    );
    let content_type = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(
        content_type.starts_with("text/event-stream"),
        "流式响应 content-type 应为 text/event-stream: {content_type}"
    );
    let text = resp.text().await.expect("stream body");
    let payloads = sse_data_payloads(&text);
    assert_eq!(
        payloads.len(),
        SSE_FRAMES.len() + 1,
        "SSE data 帧数应一致: {text}"
    );
    for (got, want) in payloads.iter().zip(SSE_FRAMES.iter()) {
        let got: Value =
            serde_json::from_str(got).unwrap_or_else(|e| panic!("帧应为合法 JSON: {got}: {e}"));
        let want: Value = serde_json::from_str(want).expect("期望帧 JSON");
        assert_eq!(got, want, "SSE 帧内容与顺序应与假上游回放一致");
    }
    assert_eq!(
        payloads.last().expect("[DONE] 帧"),
        "[DONE]",
        "流应以 [DONE] 终止"
    );

    // 请求改写：square 应以模型 api_key 调上游、model 替换为 upstream_model。
    // 块作用域收口 std MutexGuard（clippy await_holding_lock 不识别显式 drop）。
    {
        let calls = upstream_calls.lock().expect("captured lock");
        assert_eq!(calls.len(), 1, "假上游应收到恰好一次调用: {calls:?}");
        assert_eq!(
            calls[0].authorization, "Bearer sk-e2e-upstream",
            "square 应以模型 api_key 调上游"
        );
        assert_eq!(
            calls[0].model, "Qwen3.8-27B",
            "上游应收到改写后的 upstream_model"
        );
    }

    // ---- 场景 2：square 记账（A7 用例 3 断言点 2）。----
    let log = wait_usage_log(&client, &square.base, &admin_token, &user_id).await;
    assert_eq!(log["status"], "ok", "成功调用应记 status=ok: {log}");
    assert_eq!(
        log["api_key_id"], "jwt-direct",
        "JWT 直调应归 jwt-direct 哨兵: {log}"
    );
    assert_eq!(log["model_id"], "Qwen3.8-27B");
    assert_eq!(
        log["prompt_tokens"], 10,
        "usage 帧旁路解析应落 token 数: {log}"
    );
    assert_eq!(
        log["completion_tokens"], 5,
        "usage 帧旁路解析应落 token 数: {log}"
    );

    // ---- 场景 3：square 401 → D7 信封（A7 用例 3 断言点 3）。----
    // 覆盖唯一候选为非法 token（无需重启 square 换签名密钥）。
    let poisoned = client
        .post(format!(
            "{}/v1/secrets/{}{}",
            ava.base, SQUARE_TOKEN_KEY_PREFIX, user_id
        ))
        .header("x-ava-token", token.as_str())
        .json(&json!({ "value": "not-a-valid-jwt" }))
        .send()
        .await
        .expect("poison square token secret");
    assert_eq!(poisoned.status().as_u16(), 200, "写入 secret 应成功");

    let resp = client
        .post(format!("{}/square-gw/v1/chat/completions", ava.base))
        .header("x-ava-token", token.as_str())
        .json(&json!({
            "model": "Qwen3.8-27B",
            "stream": false,
            "messages": [{ "role": "user", "content": "再打个招呼" }],
        }))
        .send()
        .await
        .expect("proxy call with expired token");
    assert_eq!(
        resp.status().as_u16(),
        401,
        "候选耗尽应映射 401: {}",
        resp.status()
    );
    let body: Value = resp.json().await.expect("d7 envelope json");
    assert_eq!(
        body,
        json!({
            "error": {
                "message": "square 登录已过期，请重新登录企业账号",
                "code": "square_token_expired",
                "type": "invalid_request_error",
            }
        }),
        "401 应映射 D7 square_token_expired 信封: {body}"
    );
    assert_eq!(
        upstream_calls.lock().expect("captured lock").len(),
        1,
        "401 后不应再触达假上游（square 鉴权层拦截）"
    );
}
