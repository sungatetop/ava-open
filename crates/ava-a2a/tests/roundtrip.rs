//! ava-a2a 端到端测试：a2a-rs JSON-RPC Server（axum 内存装配）+ `A2aClient` 全链路往返。
//!
//! 覆盖 A2A v1.0 核心路径：SendMessage（阻塞至落地）、GetTask、CancelTask、
//! AgentCard 发现（well-known）。

use std::sync::Arc;

use a2a_rs::adapter::business::{Responder, ResponderMessageHandler};
use async_trait::async_trait;
use axum::routing::get;
use tokio::net::TcpListener;

use ava_a2a::{
    A2aClient, A2AError, InMemoryStreamingHandler, InMemoryTaskStorage, JsonRpcAdapter, Message,
    Part, Role, SendCompletion, SimpleAgentInfo, Task, TaskState, jsonrpc_router, result_text,
};

/// Echo Responder：回显输入文本并把任务驱动到 Completed。
struct Echo;

#[async_trait]
impl Responder for Echo {
    async fn respond(&self, message: &Message, task: &Task) -> Result<(Message, TaskState), A2AError> {
        let echoed = message
            .parts
            .iter()
            .filter_map(|p| p.get_text())
            .collect::<Vec<_>>()
            .join("\n");
        let reply = Message::builder()
            .role(Role::Agent)
            .parts(vec![Part::text(format!("echo: {echoed}"))])
            .message_id(uuid::Uuid::new_v4().to_string())
            .task_id(task.id.clone())
            .context_id(message.context_id.clone())
            .build();
        Ok((reply, TaskState::Completed))
    }
}

/// 装配内存态 echo server：返回 JSON-RPC 端点与 well-known 卡片 URL。
async fn spawn_echo_server() -> Result<(String, String), Box<dyn std::error::Error + Send + Sync>> {
    let storage = InMemoryTaskStorage::new();
    let push = storage.push_notifier();
    let handler =
        ResponderMessageHandler::new(storage.clone(), InMemoryStreamingHandler::new(), push, Echo);
    let agent_info = SimpleAgentInfo::new(
        "echo-agent".to_string(),
        "http://127.0.0.1:0/.well-known/agent-card.json".to_string(),
    )
    .with_description("echo server for roundtrip test".to_string());
    let adapter = JsonRpcAdapter::new(handler, storage.clone(), storage, agent_info.clone())
        .with_streaming_handler(InMemoryStreamingHandler::new());

    let card = a2a_rs::services::AgentInfoProvider::get_agent_card(&agent_info).await?;
    let router = axum::Router::new()
        .nest("/a2a", jsonrpc_router(Arc::new(adapter)))
        .route(
            "/.well-known/agent-card.json",
            get(move || {
                let card = card.clone();
                async move { axum::Json(card) }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok((
        format!("http://{addr}/a2a"),
        format!("http://{addr}/.well-known/agent-card.json"),
    ))
}

#[tokio::test]
async fn send_roundtrip_returns_completed_task_with_reply() {
    let (endpoint, _card_url) = spawn_echo_server().await.unwrap();
    let client = A2aClient::new(None);

    let task = client
        .send_message(
            &endpoint,
            Message::user_text("hello".to_string(), "m-1".to_string()),
            None,
            None,
            None,
        )
        .await
        .unwrap();

    // 服务端生成任务 id；阻塞语义下返回的即是落地任务。
    assert!(!task.id.is_empty());
    assert_eq!(task.status.state, TaskState::Completed);
    assert_eq!(result_text(&task).as_deref(), Some("echo: hello"));
}

#[tokio::test]
async fn send_nowait_returns_created_task_then_poll() {
    let (endpoint, _card_url) = spawn_echo_server().await.unwrap();
    let client = A2aClient::new(None);

    let task = client
        .send_with_completion(
            &endpoint,
            Message::user_text("quick".to_string(), "m-2".to_string()),
            None,
            None,
            None,
            SendCompletion::WhenCreated,
        )
        .await
        .unwrap();

    let task_id = task.id.clone();
    // echo 立即落地；轮询 GetTask 应读到 Completed。
    let mut state = task.status.state;
    for _ in 0..20 {
        if state == TaskState::Completed {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        state = client.get(&endpoint, &task_id).await.unwrap().status.state;
    }
    assert_eq!(state, TaskState::Completed);
}

#[tokio::test]
async fn get_task_roundtrip() {
    let (endpoint, _card_url) = spawn_echo_server().await.unwrap();
    let client = A2aClient::new(None);

    let task = client
        .send_message(
            &endpoint,
            Message::user_text("remember".to_string(), "m-3".to_string()),
            None,
            None,
            None,
        )
        .await
        .unwrap();

    let fetched = client.get(&endpoint, &task.id).await.unwrap();
    assert_eq!(fetched.id, task.id);
    assert_eq!(fetched.context_id, task.context_id);
}

#[tokio::test]
async fn cancel_terminal_task_fails() {
    let (endpoint, _card_url) = spawn_echo_server().await.unwrap();
    let client = A2aClient::new(None);

    let task = client
        .send_message(
            &endpoint,
            Message::user_text("done already".to_string(), "m-4".to_string()),
            None,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(task.status.state, TaskState::Completed);

    // 终止态任务不可取消。注意：a2a-rs 客户端将未回映射的 A2A 专有错误码
    // （-32002）还原为 `A2AError::JsonRpc`。
    let err = client.cancel(&endpoint, &task.id).await.unwrap_err();
    assert!(
        matches!(err, A2AError::JsonRpc { code: -32002, .. })
            || matches!(err, A2AError::TaskNotCancelable(_)),
        "{err}"
    );
}

#[tokio::test]
async fn fetch_agent_card_discovers_endpoint() {
    let (_endpoint, card_url) = spawn_echo_server().await.unwrap();
    let client = A2aClient::new(None);

    let card = client.fetch_agent_card(&card_url).await.unwrap();
    assert_eq!(card.name, "echo-agent");
    assert_eq!(card.description, "echo server for roundtrip test");
    assert_eq!(card.preferred_transport(), "JSONRPC");
    assert!(!card.url().is_empty());
}

/// 捕获 `Authorization` 头的卡片桩服务：`.json` 路径触发 client 的
/// `fetch_card_direct`（该路径上 client 会附带 Bearer 令牌）。
async fn spawn_card_header_stub(
    seen: Arc<std::sync::Mutex<Option<Option<String>>>>,
) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let card = a2a_rs::services::AgentInfoProvider::get_agent_card(&SimpleAgentInfo::new(
        "stub".to_string(),
        format!("http://{addr}/.well-known/agent-card.json"),
    ))
    .await?;
    let app = axum::Router::new().route(
        "/card.json",
        axum::routing::get(move |headers: axum::http::HeaderMap| {
            let seen = Arc::clone(&seen);
            let card = card.clone();
            async move {
                let auth = headers
                    .get(axum::http::header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                // 测试辅助闭包不在 #[test] 函数体内（unwrap_used lint 覆盖不到豁免），
                // 中毒锁按标准模式解包。
                *seen
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(auth);
                axum::Json(card)
            }
        }),
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(format!("http://{addr}/card.json"))
}

#[tokio::test]
async fn bearer_token_header_sent_when_configured() {
    let seen = Arc::new(std::sync::Mutex::new(None));
    let card_url = spawn_card_header_stub(Arc::clone(&seen)).await.unwrap();

    A2aClient::new(Some("tok-x".to_string()))
        .fetch_agent_card(&card_url)
        .await
        .unwrap();

    assert_eq!(
        seen.lock().unwrap().clone(),
        Some(Some("Bearer tok-x".to_string())),
        "配置令牌后出站请求必须携带 Authorization: Bearer 头"
    );
}

#[tokio::test]
async fn no_auth_header_when_token_unconfigured() {
    let seen = Arc::new(std::sync::Mutex::new(None));
    let card_url = spawn_card_header_stub(Arc::clone(&seen)).await.unwrap();

    A2aClient::new(None)
        .fetch_agent_card(&card_url)
        .await
        .unwrap();

    assert_eq!(
        seen.lock().unwrap().clone(),
        Some(None),
        "未配置令牌时不携带 Authorization 头（fail-open 对称）"
    );
}
