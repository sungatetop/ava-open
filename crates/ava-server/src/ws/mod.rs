//! WebSocket 订阅与限流集成（借鉴 OpenWorker `server/app.py`）。
//! 对 WS 连接施加帧上限与速率限制，防止本地恶意进程滥用。

use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use futures_util::StreamExt;

use crate::security::{
    RateLimiter, WS_MAX_FRAME_BYTES, WS_RATE_LIMIT_COUNT, WS_RATE_LIMIT_WINDOW_SECONDS,
};

/// 处理一条 WS 连接：对入站帧做帧上限与速率限制。
///
/// 返回 ()（on_upgrade 要求）；超限时关闭连接。
pub async fn handle_ws(mut socket: WebSocket) {
    let limiter = RateLimiter::new(
        WS_RATE_LIMIT_COUNT,
        Duration::from_secs(WS_RATE_LIMIT_WINDOW_SECONDS),
    );

    while let Some(Ok(msg)) = socket.next().await {
        // 帧字节上限
        let frame_bytes = match &msg {
            Message::Text(t) => t.len(),
            Message::Binary(b) => b.len(),
            _ => 0,
        };
        if frame_bytes > WS_MAX_FRAME_BYTES {
            let _ = socket.send(Message::Close(None)).await;
            return;
        }
        // 速率限制
        if !limiter.allow() {
            let _ = socket.send(Message::Close(None)).await;
            return;
        }
        // 订阅消息：此处仅回显确认；业务消息由上层会话装配消费。
        if let Message::Text(text) = msg {
            let _ = socket.send(Message::Text(text)).await;
        }
    }
}

/// Lagged 丢帧可见化：向客户端下发 `events_dropped` 提示帧（count = 丢弃帧数）。
///
/// 广播缓冲溢出时被丢帧可能含 `run_end` 等终态关键帧——此前静默 `continue` 会让前端
/// busy 态永久卡死（messages_state 快照不含 isLoading，重连也无法自愈）。前端收到
/// 该帧后按 server 权威运行快照（`/v1/sessions/running`）重校准运行态。
async fn notify_events_dropped(socket: &mut WebSocket, count: u64) {
    tracing::warn!("WS 广播 Lagged：丢弃 {count} 帧，已下发 events_dropped 提示客户端重校准");
    let text = serde_json::json!({ "type": "events_dropped", "count": count }).to_string();
    let _ = socket.send(Message::Text(text.into())).await;
}

/// WS 订阅快照帧载荷（`messages_state`，演进 B 两形态）：**全量快照**
/// （`cursor` = None，整体替换语义——旧客户端与 Canvas 内嵌聊天兼容路径）与
/// **尾窗快照**（升级带 `window` 查询参数，`cursor` = 窗口最旧消息 uuid、
/// `has_more` = 游标方向仍有更早轮次，对齐 dsh follow 快照）。
pub struct WsMessagesSnapshot {
    /// 快照消息投影（时间升序）。
    pub messages: Vec<crate::sessions::MessageDto>,
    /// 尾窗游标（全量快照为 None）。
    pub cursor: Option<String>,
    /// 游标方向仍有更早轮次（全量快照为 None）。
    pub has_more: Option<bool>,
}

/// 处理 `/ws/session/{id}` 连接：订阅该会话的事件广播与浏览器命令广播，
/// 把每个 `SessionEvent` / `BrowserDispatch` 序列化为 JSON 文本推送；连接关闭即停止。
///
/// 连接建立先推 `messages_state` 快照帧（`WsMessagesSnapshot`：全量或尾窗 +
/// `cursor` / `has_more`，由升级查询参数 `window` 决定形态）与
/// `projection_baseline` 基线帧（各投影整体值 + 水位，`SessionService::projection_baseline`
/// 同源），随后进入实时事件循环——断线重连 / 后加入者以快照对齐 live 态（pi 快照
/// 语义），快照与订阅缓冲窗口的重叠由前端按 uuid 幂等合并；投影 delta 由前端按
/// 水位（`as_of_seq`）丢弃陈旧帧防回退。
pub async fn handle_session_ws(
    mut socket: WebSocket,
    mut rx: tokio::sync::broadcast::Receiver<crate::session_run::SessionEvent>,
    mut brx: tokio::sync::broadcast::Receiver<crate::browser_cmd::BrowserDispatch>,
    snapshot: WsMessagesSnapshot,
    baseline: Option<ava_harness::transcript::projection::ProjectionSnapshot>,
) {
    // 连接建立即发送就绪事件，便于前端感知订阅成功。
    let _ = socket
        .send(Message::Text(r#"{"type":"connected"}"#.to_string().into()))
        .await;
    // 消息快照（空会话不发，节省一次空帧）；与实时事件同走 SessionEvent
    // 信封序列化路径（S5 收编，消灭裸 json!）。
    if !snapshot.messages.is_empty() {
        let text = serde_json::to_string(&crate::session_run::SessionEvent::MessagesState {
            messages: snapshot.messages,
            cursor: snapshot.cursor,
            has_more: snapshot.has_more,
        })
        .unwrap_or_default();
        if socket.send(Message::Text(text.into())).await.is_err() {
            return;
        }
    }
    // 投影基线（Phase 3）：各投影整体值 + 水位；前端此后仅接受 `as_of_seq`
    // 更大的 projection_delta（订阅先于快照读取，缓冲窗口内陈旧 delta 按水位
    // 丢弃防回退）。None = 基线读取降级（不发帧，前端走 REST 兜底）。
    if let Some(baseline) = baseline {
        let text = serde_json::to_string(&crate::session_run::SessionEvent::ProjectionBaseline {
            as_of_seq: baseline.as_of_seq,
            values: baseline.values,
        })
        .unwrap_or_default();
        if socket.send(Message::Text(text.into())).await.is_err() {
            return;
        }
    }

    // 两个广播源的存活标记：Closed 仅禁用自身分支，先排空另一源缓冲帧再退出——
    // 会话删除时 brx 先 Closed 抢占 select 会丢弃 rx 缓冲中的 Tombstone（§9-4）。
    let mut rx_open = true;
    let mut brx_open = true;

    loop {
        tokio::select! {
            // 前端关闭/发送关闭帧 → 结束。
            msg = socket.next() => {
                match msg {
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
            // 事件广播 → 推送。
            evt = rx.recv(), if rx_open => {
                match evt {
                    Ok(item) => {
                        let text = serde_json::to_string(&item).unwrap_or_default();
                        if socket.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        // 丢帧可见化：被丢帧可能含 run_end 等终态关键帧，
                        // 通知前端按权威运行快照重校准（busy 自愈）。
                        notify_events_dropped(&mut socket, n).await;
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => rx_open = false,
                }
            }
            // 浏览器命令广播 → 包装为 browser_cmd_request 帧推送。
            dispatch = brx.recv(), if brx_open => {
                match dispatch {
                    Ok(item) => {
                        let text = serde_json::json!({
                            "type": "browser_cmd_request",
                            "request_id": item.request_id,
                            "tab_id": item.tab_id,
                            "cmd": item.cmd,
                        });
                        if socket.send(Message::Text(text.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => brx_open = false,
                }
            }
        }
        // 两个广播源均已收尾（缓冲排空）→ 连接结束。
        if !rx_open && !brx_open {
            break;
        }
    }
}

/// 处理 `/ws/events` 连接：订阅全局渠道事件流（sessions_changed / session_update）
/// 与全局浏览器命令流（`browser_cmd_request`，无会话 WS 订阅时的兜底通道），
/// 把每个事件序列化为 JSON 文本推送。供桌面端常驻连接刷新会话列表、
/// 感知非当前会话的渠道新消息、接收内置浏览器命令。
pub async fn handle_global_events_ws(
    mut socket: WebSocket,
    mut rx: tokio::sync::broadcast::Receiver<serde_json::Value>,
    mut brx: tokio::sync::broadcast::Receiver<crate::browser_cmd::BrowserDispatch>,
) {
    // 连接建立即发送就绪事件，便于前端感知订阅成功。
    let _ = socket
        .send(Message::Text(r#"{"type":"connected"}"#.to_string().into()))
        .await;

    loop {
        tokio::select! {
            // 前端关闭/发送关闭帧 → 结束。
            msg = socket.next() => {
                match msg {
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
            // 全局渠道事件 → 推送。
            evt = rx.recv() => {
                match evt {
                    Ok(item) => {
                        let text = serde_json::to_string(&item).unwrap_or_default();
                        if socket.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        // 丢帧可见化（sessions_changed 等被丢后前端可感知并兜底刷新）。
                        notify_events_dropped(&mut socket, n).await;
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
            // 全局浏览器命令 → 包装为 browser_cmd_request 帧推送（与 session WS 同格式）。
            dispatch = brx.recv() => {
                match dispatch {
                    Ok(item) => {
                        let text = serde_json::json!({
                            "type": "browser_cmd_request",
                            "request_id": item.request_id,
                            "tab_id": item.tab_id,
                            "cmd": item.cmd,
                        });
                        if socket.send(Message::Text(text.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
}
