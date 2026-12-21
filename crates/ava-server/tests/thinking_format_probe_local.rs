//! 思考开关形态自动探测端到端验收（ADR-002 D1/D3）：真实启动 `ava-server`
//! 子进程（独立临时 `AVA_HOME`），经真实 API 建模型记录并跑模型「测试」入口，
//! 断言 `thinking_format` 自动落库、`probed` 透出「思考开关协议」、显式配置
//! 不被探测覆盖、以及 tools/vision 齐备时仍独立执行 thinking_format 探测。
//!
//! 运行：`cargo test -p ava-server --test thinking_format_probe_local -- --ignored --nocapture`
//! 需 local 供应商可达（真实 API，不模拟数据）。

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// local 供应商（见项目规范「冒烟测试统一使用 local 供应商」）。
const BASE_URL: &str = "http://127.0.0.1/v1";
const API_KEY: &str = "sk-redacted-for-open-source";
const MODEL_ID: &str = "Qwen3.8-27B";
const PASSWORD: &str = "probe-pass-1234";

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

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

async fn wait_ready(client: &reqwest::Client, url: &str, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(response) = client.get(url).send().await {
            if response.status().as_u16() == 200 {
                return;
            }
        }
        assert!(Instant::now() < deadline, "{label} 未在 30s 内就绪");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn spawn_server() -> ChildServer {
    let tag = format!("{}_{}", std::process::id(), free_port());
    let root = std::env::temp_dir().join(format!("ava_tf_probe_home_{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create ava home");
    let port = free_port();
    let child = Command::new(env!("CARGO_BIN_EXE_ava-server"))
        .env("AVA_HOME", &root)
        .env("AVA_SERVER_HOST", "127.0.0.1")
        .env("AVA_SERVER_PORT", port.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn ava-server");
    let base = format!("http://127.0.0.1:{port}");
    let server = ChildServer {
        child,
        base: base.clone(),
        root,
    };
    wait_ready(
        &reqwest::Client::new(),
        &format!("{base}/v1/health"),
        "ava-server",
    )
    .await;
    server
}

async fn register(client: &reqwest::Client, base: &str) -> String {
    let res = client
        .post(format!("{base}/v1/auth/register"))
        .json(&json!({ "username": "tf_probe_user", "password": PASSWORD }))
        .send()
        .await
        .expect("register request");
    let status = res.status();
    let body: Value = res.json().await.expect("register json");
    assert_eq!(status.as_u16(), 200, "注册失败: {body}");
    body["token"].as_str().expect("token").to_string()
}

/// 建一个指向 local 供应商的 provider 行 + 模型记录，返回模型完整 id。
async fn create_model(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    provider: &str,
    capabilities: Option<Value>,
) -> String {
    let prov = client
        .post(format!("{base}/v1/providers"))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({
            "name": provider,
            "base_url": BASE_URL,
            "api_key": API_KEY,
        }))
        .send()
        .await
        .expect("create provider");
    assert_eq!(
        prov.status().as_u16(),
        201,
        "创建 provider 失败: {}",
        prov.text().await.unwrap_or_default()
    );
    let mut body = json!({ "provider_name": provider, "model_id": MODEL_ID });
    if let Some(caps) = capabilities {
        body["capabilities"] = caps;
    }
    let res = client
        .post(format!("{base}/v1/models"))
        .header("Authorization", format!("Bearer {token}"))
        .json(&body)
        .send()
        .await
        .expect("create model");
    let status = res.status();
    let view: Value = res.json().await.expect("create model json");
    assert_eq!(status.as_u16(), 201, "创建模型失败: {view}");
    view["id"].as_str().expect("model id").to_string()
}

/// 调模型「测试」入口，返回响应 JSON（断言 ok=true）。
async fn test_model(client: &reqwest::Client, base: &str, token: &str, id: &str) -> Value {
    let res = client
        .post(format!("{base}/v1/models/{id}/test"))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({}))
        .send()
        .await
        .expect("test model");
    let status = res.status();
    let body: Value = res.json().await.expect("test json");
    assert_eq!(status.as_u16(), 200, "测试入口 HTTP 失败: {body}");
    assert_eq!(body["ok"], json!(true), "模型测试应通过: {body}");
    body
}

async fn get_model(client: &reqwest::Client, base: &str, token: &str, id: &str) -> Value {
    let res = client
        .get(format!("{base}/v1/models/{id}"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("get model");
    assert_eq!(res.status().as_u16(), 200, "GET 模型详情失败");
    res.json().await.expect("model view json")
}

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn probing_persists_thinking_format_and_respects_explicit_config() {
    let server = spawn_server().await;
    let base = server.base.clone();
    let client = reqwest::Client::new();
    let token = register(&client, &base).await;

    // ---- 1. 默认能力（thinking_format=None）：测试自动探测并落库 ----
    let auto_id = create_model(&client, &base, &token, "local-probe", None).await;
    let started = Instant::now();
    let out = test_model(&client, &base, &token, &auto_id).await;
    println!(
        "[自动探测] probed={:?} 耗时 {}ms（含工具/视觉与思考探测）",
        out["probed"],
        started.elapsed().as_millis()
    );
    let probed = out["probed"].as_array().expect("probed 应存在");
    assert!(
        probed.iter().any(|v| v == "思考开关协议"),
        "probed 应含「思考开关协议」: {out}"
    );
    let view = get_model(&client, &base, &token, &auto_id).await;
    assert_eq!(
        view["capabilities"]["thinking_format"],
        json!("qwen_chat_template"),
        "自动探测应落库 qwen_chat_template: {view}"
    );

    // ---- 2. 显式配置优先：thinking_format 已为 Some 时不被探测覆盖 ----
    let explicit_id = create_model(
        &client,
        &base,
        &token,
        "local-explicit",
        Some(json!({ "thinking_format": "qwen", "tools": true, "vision": true })),
    )
    .await;
    let out = test_model(&client, &base, &token, &explicit_id).await;
    println!("[显式优先] probed={:?}", out["probed"]);
    assert!(
        out.get("probed").is_none(),
        "显式配置齐全时不应有任何探测写入: {out}"
    );
    let view = get_model(&client, &base, &token, &explicit_id).await;
    assert_eq!(
        view["capabilities"]["thinking_format"],
        json!("qwen"),
        "显式配置不得被探测覆盖: {view}"
    );

    // ---- 3. tools/vision 齐备时仍独立探测 thinking_format（D3 按维度跳过）----
    let think_only_id = create_model(
        &client,
        &base,
        &token,
        "local-thinkonly",
        Some(json!({ "tools": true, "vision": true })),
    )
    .await;
    let out = test_model(&client, &base, &token, &think_only_id).await;
    println!("[仅探测思考] probed={:?}", out["probed"]);
    assert_eq!(
        out["probed"],
        json!(["思考开关协议"]),
        "tools/vision 已知时应只探测思考形态: {out}"
    );
    let view = get_model(&client, &base, &token, &think_only_id).await;
    assert_eq!(
        view["capabilities"]["thinking_format"],
        json!("qwen_chat_template"),
        "thinking_format 应被写入: {view}"
    );
}
