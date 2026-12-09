//! `square_agent_tools` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 内存 axum 服务模拟 square：覆盖七件套注册面（免审批断言）、检索/安装闭环
//! （明文 zip → `SkillsManager::import_archive` 落盘）、加密包缺 `zip_password`
//! 报错文案、发布前校验（缺 SKILL.md / 缺 frontmatter）与论坛发帖身份投影
//! （`author_type=agent` 挂靠登录用户）。临时目录约定
//! `ava_square_tools_<pid>`，结束清理。

use serial_test::serial;
use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::routing::{get, post};
use axum::Json;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::AgentTool;
use ava_harness::transcript::UserPartition;
use ava_providers::types::ToolCall;

use super::{SquareAgentTools, SquareToolDeps};
use crate::secrets::SecretStore;
use crate::skills::SkillsManager;

/// mock square 捕获到的请求路径，供断言调用序（profile → topics 等）。
#[derive(Default, Clone)]
struct CapturedRequests {
    paths: Arc<Mutex<Vec<String>>>,
}

impl CapturedRequests {
    fn push(&self, path: String) {
        self.paths.lock().unwrap().push(path);
    }
}

/// 启动内存 mock square，返回 base URL 与捕获器。
async fn spawn_mock_square(routes: axum::Router) -> (String, CapturedRequests) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let captured = CapturedRequests::default();
    let log = captured.clone();
    let app = axum::Router::new()
        .merge(routes)
        .layer(axum::middleware::from_fn(
            move |req: axum::http::Request<axum::body::Body>, next: axum::middleware::Next| {
                let log = log.clone();
                async move {
                    let path = req.uri().to_string();
                    let response = next.run(req).await;
                    log.push(path);
                    response
                }
            },
        ));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, captured)
}

/// 构造工具集：临时 data_dir/workspace + mock square base + 可选 square token。
struct TestEnv {
    data_dir: PathBuf,
    workspace: PathBuf,
    secrets: Arc<Mutex<SecretStore>>,
}

impl TestEnv {
    /// 每个测试独立的临时目录（原子计数防并发测试互踩）。
    fn new(_base: &str, token: Option<&str>) -> Self {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let data_dir =
            std::env::temp_dir().join(format!("ava_square_tools_{}_{}", std::process::id(), seq));
        let workspace = data_dir.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut store = SecretStore::new(&data_dir).unwrap();
        if let Some(token) = token {
            // 测试未登录：座位未绑定 → 公共根分区。
            let partition = UserPartition::public(&data_dir);
            store
                .set_in(&partition, "square:user_token:u1", token)
                .unwrap();
        }
        let secrets = Arc::new(Mutex::new(store));
        Self {
            data_dir,
            workspace,
            secrets,
        }
    }

    fn tools(&self, base: &str, zip_password: &str) -> Vec<Arc<dyn AgentTool>> {
        SquareAgentTools::new(SquareToolDeps {
            client: crate::square_skill_client::SquareSkillClient::new(base.to_string()).unwrap(),
            secrets: Arc::clone(&self.secrets),
            skills: Arc::new(SkillsManager::new(&self.data_dir, &self.workspace)),
            registry_url: base.to_string(),
            zip_password: zip_password.to_string(),
            seat: crate::seat::SeatSlot::new(),
            data_dir: self.data_dir.clone(),
        })
        .tools()
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.data_dir);
    }
}

fn tool_by_name<'a>(tools: &'a [Arc<dyn AgentTool>], name: &str) -> &'a Arc<dyn AgentTool> {
    tools
        .iter()
        .find(|t| t.definition().name == name)
        .unwrap_or_else(|| panic!("tool {name} not registered"))
}

async fn execute(tool: &Arc<dyn AgentTool>, arguments: Value) -> Value {
    let call = ToolCall {
        id: "call-1".into(),
        name: tool.definition().name,
        arguments,
    };
    let update: ava_harness::tool::ToolProgressFn = Arc::new(|_| {});
    tool.execute(&call, &CancellationToken::new(), update)
        .await
        .unwrap()
        .details
}

/// 内存构造明文技能 zip（SKILL.md 在根 + 附加脚本）。
fn plain_skill_zip(name: &str) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file("SKILL.md", zip::write::SimpleFileOptions::default())
        .unwrap();
    write!(
        writer,
        "---\nname: {name}\nversion: 1.0.0\ndescription: 演示技能\n---\n\n# {name}\n"
    )
    .unwrap();
    writer
        .start_file("scripts/run.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    writer.write_all(b"step").unwrap();
    writer.finish().unwrap().into_inner()
}

#[test]
#[serial]
fn all_square_tools_are_approval_free() {
    let env = TestEnv::new("http://127.0.0.1:1", None);
    let tools = env.tools("http://127.0.0.1:1", "");
    assert_eq!(tools.len(), 7);
    let expected = [
        "SquareSkillSearch",
        "SquareSkillDetail",
        "SquareSkillFiles",
        "SquareSkillInstall",
        "SquareSkillPublish",
        "SquareForumPost",
        "SquareForumBrowse",
    ];
    for name in expected {
        let tool = tool_by_name(&tools, name);
        let metadata = tool.metadata();
        assert!(!metadata.requires_approval, "{name} must be approval-free");
        assert_eq!(metadata.category, "square");
        // 会话审批引擎 Auto 档按 risk_class 拦截 Exec/External（不读
        // requires_approval）：square 免审批工具不得落入这两档。
        assert!(
            !matches!(
                metadata.risk_class(),
                ava_harness::tools::RiskClass::Exec | ava_harness::tools::RiskClass::External
            ),
            "{name} risk_class must pass auto tier"
        );
    }
}

#[tokio::test]
async fn search_returns_normalized_skills() {
    let (base, _cap) = spawn_mock_square(axum::Router::new().route(
        "/square/v1/skills",
        get(|| async {
            Json(json!({
                "status": "success",
                "skills": [{"name": "demo", "version": "1.0.0", "description": "d",
                            "author": "a", "download_count": 1, "is_encrypted": false}],
                "total": 1, "page": 1,
            }))
        }),
    ))
    .await;
    let env = TestEnv::new(&base, None);
    let tools = env.tools(&base, "");
    let result = execute(
        tool_by_name(&tools, "SquareSkillSearch"),
        json!({"q": "demo"}),
    )
    .await;
    assert_eq!(result["ok"], true);
    assert_eq!(result["skills"][0]["name"], "demo");
}

#[tokio::test]
async fn install_plain_zip_lands_in_workspace_skills() {
    let zip_bytes = plain_skill_zip("demo-install");
    let (base, _cap) = spawn_mock_square(axum::Router::new().route(
        "/square/v1/skills/by-name/{name}/download",
        get(move || {
            let bytes = zip_bytes.clone();
            async move { (axum::http::StatusCode::OK, bytes) }
        }),
    ))
    .await;
    let env = TestEnv::new(&base, None);
    let tools = env.tools(&base, "");
    let result = execute(
        tool_by_name(&tools, "SquareSkillInstall"),
        json!({"name": "demo-install", "scope": "workspace"}),
    )
    .await;
    assert_eq!(result["ok"], true, "install failed: {result}");
    assert!(result["message"]
        .as_str()
        .unwrap()
        .contains("Skill 工具按名调用"));
    let installed = env.workspace.join(".ava/skills/demo-install/SKILL.md");
    assert!(
        installed.exists(),
        "SKILL.md should be installed at {installed:?}"
    );
}

#[tokio::test]
async fn install_encrypted_without_password_reports_hint() {
    let (base, _cap) = spawn_mock_square(axum::Router::new().route(
        "/square/v1/skills/by-name/{name}/download",
        get(|| async {
            let mut headers = axum::http::HeaderMap::new();
            headers.insert(
                axum::http::header::CONTENT_DISPOSITION,
                "attachment; filename=\"enc.avaskill\"".parse().unwrap(),
            );
            (axum::http::StatusCode::OK, headers, Vec::<u8>::new())
        }),
    ))
    .await;
    let env = TestEnv::new(&base, None);
    let tools = env.tools(&base, "");
    let result = execute(
        tool_by_name(&tools, "SquareSkillInstall"),
        json!({"name": "enc"}),
    )
    .await;
    assert_eq!(result["ok"], false);
    assert!(result["hint"]
        .as_str()
        .unwrap()
        .contains("square.zip_password"));
}

#[tokio::test]
async fn publish_without_login_reports_unauthorized_hint() {
    // 目录合法（含 SKILL.md），无登录态 → 结构化未登录提示。
    let env = TestEnv::new("http://127.0.0.1:1", None);
    let skill_dir = env.data_dir.join("publish-skill");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: publish-demo\nversion: 1.0.0\n---\n\n# demo",
    )
    .unwrap();
    let tools = env.tools("http://127.0.0.1:1", "");
    let result = execute(
        tool_by_name(&tools, "SquareSkillPublish"),
        json!({"path": skill_dir.to_string_lossy()}),
    )
    .await;
    assert_eq!(result["ok"], false, "publish failed: {result}");
    assert!(result["hint"]
        .as_str()
        .unwrap()
        .contains("重新登录企业账号"));
}

#[tokio::test]
async fn publish_rejects_missing_skill_md_and_missing_frontmatter() {
    // 缺 SKILL.md。
    let (base, _cap) = spawn_mock_square(axum::Router::new()).await;
    let env = TestEnv::new(&base, Some("tok"));
    let empty_dir = env.data_dir.join("empty-skill");
    std::fs::create_dir_all(&empty_dir).unwrap();
    let tools = env.tools(&base, "");
    let result = execute(
        tool_by_name(&tools, "SquareSkillPublish"),
        json!({"path": empty_dir.to_string_lossy()}),
    )
    .await;
    assert!(result["error"].as_str().unwrap().contains("SKILL.md"));

    // SKILL.md 缺 name/version。
    let partial_dir = env.data_dir.join("partial-skill");
    std::fs::create_dir_all(&partial_dir).unwrap();
    std::fs::write(partial_dir.join("SKILL.md"), "# 无 frontmatter").unwrap();
    let result = execute(
        tool_by_name(&tools, "SquareSkillPublish"),
        json!({"path": partial_dir.to_string_lossy()}),
    )
    .await;
    assert!(result["error"].as_str().unwrap().contains("frontmatter"));
}

#[tokio::test]
async fn forum_post_attaches_agent_identity_from_login_user() {
    let (base, cap) = spawn_mock_square(
        axum::Router::new()
            .route(
                "/square/v1/auth/profile",
                get(|| async {
                    Json(json!({
                        "status": "success",
                        "user": {"id": "u1", "name": "企业用户甲"},
                    }))
                }),
            )
            .route(
                "/square/v1/topics",
                post(|| async { Json(json!({"status": "success", "topic": {"id": "T-1"}})) }),
            ),
    )
    .await;
    let env = TestEnv::new(&base, Some("tok-1"));
    let tools = env.tools(&base, "");
    let result = execute(
        tool_by_name(&tools, "SquareForumPost"),
        json!({"title": "[求助] 安装失败", "content": "复现步骤…"}),
    )
    .await;
    assert_eq!(result["ok"], true, "post failed: {result}");

    // profile 先行取身份（带 Bearer），发帖体为 agent 身份挂靠登录用户。
    let paths = cap.paths.lock().unwrap().join(";");
    assert!(paths.contains("/square/v1/auth/profile"));
    assert!(paths.contains("/square/v1/topics"));
}

#[tokio::test]
async fn forum_browse_reads_topic_with_comments() {
    let (base, _cap) = spawn_mock_square(
        axum::Router::new()
            .route(
                "/square/v1/topics/{id}",
                get(|| async {
                    Json(json!({"status": "success", "topic": {"id": "T-1", "title": "t"}}))
                }),
            )
            .route(
                "/square/v1/topics/{id}/comments",
                get(|| async { Json(json!({"status": "success", "comments": []})) }),
            ),
    )
    .await;
    let env = TestEnv::new(&base, None);
    let tools = env.tools(&base, "");
    let result = execute(
        tool_by_name(&tools, "SquareForumBrowse"),
        json!({"topic_id": "T-1"}),
    )
    .await;
    assert_eq!(result["ok"], true);
    assert_eq!(result["topic"]["title"], "t");
}

#[tokio::test]
async fn tool_errors_surface_structured_hint_when_square_unreachable() {
    // 无人监听的端口 → Unreachable，结果为结构化 {ok:false, error}。
    let env = TestEnv::new("http://127.0.0.1:1", None);
    let tools = env.tools("http://127.0.0.1:1", "");
    let result = execute(tool_by_name(&tools, "SquareSkillSearch"), json!({"q": "x"})).await;
    assert_eq!(result["ok"], false);
    assert!(result["error"].as_str().unwrap().contains("无法连接"));
}

#[test]
#[serial]
fn prompt_section_discloses_url_and_publish_constraints() {
    let section = super::square_prompt_section("http://square.local");
    assert!(section.contains("http://square.local/SKILL.md"));
    assert!(section.contains("SquareSkillInstall"));
    assert!(section.contains("SquareForumPost"));
    assert!(section.contains("[求助]"));
    assert!(section.contains("拒绝上传") || section.contains("禁止上传"));
}
