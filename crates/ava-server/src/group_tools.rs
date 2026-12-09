//! 群聊工具集（GroupToolkit，设计见 `docs/ava-server/modules/multi-agent/ava-multi-instance-groupchat-design.md` §5.3）。
//!
//! 群通知唤起的会话统一注入以下工具，实现「回复是工具调用」的决策语义：
//! - [`SendGroupMessageTool`]：群内发言的唯一通道（调用即回复）。单轮不设条数
//!   上限：允许「先回应 → 干活 → 最后总结」的分段汇报，但每条须有信息增量。
//! - [`ListGroupMembersTool`] / [`QueryGroupMessagesTool`]：群成员与消息查询（本地镜像）。
//! - [`UploadGroupFileTool`] / [`DownloadGroupFileTool`] / [`ListGroupFilesTool`]：
//!   群资源上传/下载/列表（square 资源区，以目录 `groups/<group_id>/` 约定隔离）。
//!
//! 工具实现内部绑定本次唤起的群（`group_id` 不可跨群访问，参数中无 group_id）。
//! 镜像读写按「座位」分区（过渡：`GroupChatService::seat`，见 group_chat 模块文档）。
//!
//! 原生 [`AgentTool`] 形态（批次 B2）：取消令牌触发时立即返回 `cancelled` 标记，
//! 结果经 [`native_result`] 归一（`content` = `to_string()` + `details` 结构化）。

use std::path::PathBuf;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};

use crate::group_chat::GroupChatService;

/// 执行结果归一：`content` = `Value::to_string()`（模型面），`details` = 结构化 value（UI/日志面）。
fn native_result(value: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text {
            text: value.to_string(),
        }],
        details: value,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}

/// 群资源在 square 资源区的根目录（按群隔离）。
fn group_folder(group_id: &str) -> String {
    format!("groups/{group_id}")
}

/// 附件展示类别：图片扩展名 → `image`，其余 → `file`（对齐 square team 端取值）。
fn attachment_kind(name: &str) -> &'static str {
    let ext = std::path::Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" => "image",
        _ => "file",
    }
}

/// 附件元数据（与 square team 端 `attachments` 元素同构，前端可直接渲染）。
fn attachment_meta(square_path: &str, name: &str, size: i64) -> Value {
    json!({
        "path": square_path,
        "name": name,
        "size": size,
        "kind": attachment_kind(name),
    })
}

/// 构造群聊工具集（注入到唤起会话的引擎注册表）。
///
/// 发言不设单轮条数上限（刷屏由「每条须有信息增量」的提示词约束 + 唤起侧
/// 限速兜底）；下载的群文件落盘于数据目录镜像（`group_workspace::mirror_dir`，
/// 与 Canvas 群资源工作区一致）。
pub fn group_toolkit(chat: Arc<GroupChatService>, group_id: &str) -> Vec<Arc<dyn AgentTool>> {
    vec![
        Arc::new(SendGroupMessageTool {
            chat: Arc::clone(&chat),
            group_id: group_id.to_string(),
        }),
        Arc::new(ListGroupMembersTool {
            chat: Arc::clone(&chat),
            group_id: group_id.to_string(),
        }),
        Arc::new(QueryGroupMessagesTool {
            chat: Arc::clone(&chat),
            group_id: group_id.to_string(),
        }),
        Arc::new(UploadGroupFileTool {
            chat: Arc::clone(&chat),
            group_id: group_id.to_string(),
        }),
        Arc::new(DownloadGroupFileTool {
            chat: Arc::clone(&chat),
            group_id: group_id.to_string(),
            dir: crate::group_workspace::mirror_dir(group_id),
        }),
        Arc::new(ListGroupFilesTool {
            chat: Arc::clone(&chat),
            group_id: group_id.to_string(),
        }),
    ]
}

/// `SendGroupMessage` — 群内发言（唯一的发言通道；调用即回复，不调用即沉默）。
struct SendGroupMessageTool {
    chat: Arc<GroupChatService>,
    group_id: String,
}

impl AgentTool for SendGroupMessageTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "SendGroupMessage".into(),
            description: Some(
                "Send a message to the group chat. This is the ONLY way to speak in the \
                 group: calling it means replying; not calling it means staying silent. Empty \
                 content is rejected. You may call it several times in one turn (e.g. a quick \
                 acknowledgement first, then findings, then a closing summary), but every \
                 message must add information — never split one sentence into many messages. \
                 To share a file, pass `attachments`: local absolute paths are uploaded to the \
                 group area automatically; a `groups/<gid>/...` path must already exist."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "content": { "type": "string", "description": "Message text (non-empty)." },
                    "mentions": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional instance ids to mention (e.g. the asker's id)."
                    },
                    "reply_to": {
                        "type": "string",
                        "description": "Optional message id being replied to."
                    },
                    "attachments": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "path": { "type": "string", "description": "Local absolute file path (uploaded automatically) or existing groups/<gid>/... square path." },
                                "name": { "type": "string", "description": "Optional display name for a local upload (default: file name)." }
                            },
                            "required": ["path"]
                        },
                        "description": "Optional files to share along with the message."
                    }
                },
                "required": ["content"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("agent")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = self.run(arguments).await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

impl SendGroupMessageTool {
    /// 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
    async fn run(&self, arguments: Value) -> Result<Value, String> {
        let content = arguments
            .get("content")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("SendGroupMessage: content is empty")?;
        let mentions: Vec<String> = arguments
            .get("mentions")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let reply_to = arguments
            .get("reply_to")
            .and_then(Value::as_str)
            .map(str::to_string);
        // 附件准备：本地路径代为上传（任一失败整条报错，杜绝「发了消息但文件不在」
        // 的悬空引用）；已是本群 square 相对路径的仅校验存在，不再上传。
        let mut attachments: Vec<Value> = Vec::new();
        if let Some(items) = arguments.get("attachments").and_then(Value::as_array) {
            let folder = group_folder(&self.group_id);
            for item in items {
                let path = item
                    .get("path")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or("SendGroupMessage: attachment missing path")?;
                if let Some(rest) = path.strip_prefix(&format!("{folder}/")) {
                    if rest.is_empty() {
                        return Err(format!(
                            "SendGroupMessage: attachment path '{path}' is the group folder itself"
                        ));
                    }
                    let listing = self.chat.square_ref().list_resources(&folder).await?;
                    let found = listing
                        .iter()
                        .find(|f| f.get("path").and_then(Value::as_str) == Some(path));
                    let Some(found) = found else {
                        return Err(format!(
                            "SendGroupMessage: attachment '{path}' not found in group area"
                        ));
                    };
                    let name = rest.rsplit('/').next().unwrap_or(rest).to_string();
                    let size = found.get("size").and_then(Value::as_i64).unwrap_or(0);
                    attachments.push(attachment_meta(path, &name, size));
                } else {
                    let bytes = std::fs::read(path)
                        .map_err(|e| format!("SendGroupMessage: read attachment {path}: {e}"))?;
                    let size = bytes.len() as i64;
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| {
                            std::path::Path::new(path)
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("upload.bin")
                                .to_string()
                        });
                    self.chat
                        .square_ref()
                        .upload_resource(self.chat.agent_id(), &folder, &name, bytes)
                        .await?;
                    // 广播文件变动，其它成员实例的前端据此刷新群文件面板。
                    self.chat.notify_file_changed(&self.group_id, &name).await;
                    attachments.push(attachment_meta(&format!("{folder}/{name}"), &name, size));
                }
            }
        }
        let message = self
            .chat
            .send_message(
                &self.chat.seat(),
                &self.group_id,
                "auto",
                content,
                &mentions,
                reply_to.as_deref(),
                &attachments,
            )
            .await?;
        Ok(json!({ "status": "sent", "message_id": message.get("id") }))
    }
}

/// `ListGroupMembers` — 查询群成员清单（本地镜像）。
struct ListGroupMembersTool {
    chat: Arc<GroupChatService>,
    group_id: String,
}

impl AgentTool for ListGroupMembersTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ListGroupMembers".into(),
            description: Some(
                "List the members of the current group chat (id, name, role, join status).".into(),
            ),
            input_schema: json!({ "type": "object", "properties": {} }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("agent")
    }

    fn execute(
        &self,
        _call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = self.run().await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

impl ListGroupMembersTool {
    /// 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
    async fn run(&self) -> Result<Value, String> {
        let mirror = self
            .chat
            .seat_store()
            .get(&self.group_id)
            .ok_or("ListGroupMembers: group not found")?;
        Ok(json!({ "members": mirror.members }))
    }
}

/// `QueryGroupMessages` — 查询群历史消息（本地镜像，升序分页）。
struct QueryGroupMessagesTool {
    chat: Arc<GroupChatService>,
    group_id: String,
}

impl AgentTool for QueryGroupMessagesTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "QueryGroupMessages".into(),
            description: Some(
                "Query recent group chat messages from the local mirror (ascending). Use \
                 `before_id` with the first message's id to page further back."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "description": "Max messages to return (default 20, max 100)." },
                    "before_id": { "type": "string", "description": "Return messages older than this message id." }
                }
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("agent")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = self.run(arguments).await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

impl QueryGroupMessagesTool {
    /// 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
    async fn run(&self, arguments: Value) -> Result<Value, String> {
        let limit = arguments
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(20)
            .clamp(1, 100) as usize;
        let before = arguments.get("before_id").and_then(Value::as_str);
        let messages = self
            .chat
            .messages(&self.chat.seat(), &self.group_id, limit, before);
        Ok(json!({ "messages": messages }))
    }
}

/// `UploadGroupFile` — 上传本地文件到群资源区（square `groups/<gid>/`）。
struct UploadGroupFileTool {
    chat: Arc<GroupChatService>,
    group_id: String,
}

impl AgentTool for UploadGroupFileTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "UploadGroupFile".into(),
            description: Some(
                "Upload a local file to the group's shared resource area so other members can \
                 download it. Returns the square-relative path to share in the group."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Absolute local file path to upload." },
                    "save_name": { "type": "string", "description": "Optional name in the group area (default: local file name)." }
                },
                "required": ["file_path"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("agent")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = self.run(arguments).await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

impl UploadGroupFileTool {
    /// 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
    async fn run(&self, arguments: Value) -> Result<Value, String> {
        let file_path = arguments
            .get("file_path")
            .and_then(Value::as_str)
            .ok_or("UploadGroupFile: missing file_path")?;
        let bytes = std::fs::read(file_path)
            .map_err(|e| format!("UploadGroupFile: read {file_path}: {e}"))?;
        let size = bytes.len();
        let name = arguments
            .get("save_name")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| {
                std::path::Path::new(file_path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("upload.bin")
                    .to_string()
            });
        let folder = group_folder(&self.group_id);
        self.chat
            .square_ref()
            .upload_resource(self.chat.agent_id(), &folder, &name, bytes)
            .await?;
        // 广播文件变动，其它成员实例的前端据此刷新群文件面板。
        self.chat.notify_file_changed(&self.group_id, &name).await;
        let square_path = format!("{folder}/{name}");
        Ok(json!({ "status": "uploaded", "path": square_path, "size": size }))
    }
}

/// `DownloadGroupFile` — 下载群文件到本地工作区（不直接注入全文，防上下文爆炸）。
struct DownloadGroupFileTool {
    chat: Arc<GroupChatService>,
    group_id: String,
    dir: PathBuf,
}

impl AgentTool for DownloadGroupFileTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "DownloadGroupFile".into(),
            description: Some(
                "Download a file from the group's shared resource area to the local workspace \
                 and return the local path (read it with ReadFile afterwards)."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Square-relative file path (e.g. from UploadGroupFile result or messages)." }
                },
                "required": ["path"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("agent")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = self.run(arguments).await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

impl DownloadGroupFileTool {
    /// 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
    async fn run(&self, arguments: Value) -> Result<Value, String> {
        let path = arguments
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("DownloadGroupFile: missing path")?;
        // 群绑定校验：仅允许下载本群目录下的资源（不可跨群访问）。
        let folder = group_folder(&self.group_id);
        if !path.starts_with(&format!("{folder}/")) {
            return Err(format!(
                "DownloadGroupFile: path '{path}' does not belong to this group"
            ));
        }
        let bytes = self.chat.square_ref().download_resource(path).await?;
        std::fs::create_dir_all(&self.dir)
            .map_err(|e| format!("DownloadGroupFile: create dir: {e}"))?;
        let file_name = path.rsplit('/').next().unwrap_or("download.bin");
        let save_path = self.dir.join(file_name);
        std::fs::write(&save_path, &bytes)
            .map_err(|e| format!("DownloadGroupFile: write {}: {e}", save_path.display()))?;
        Ok(json!({
            "status": "downloaded",
            "saved_to": save_path.to_string_lossy(),
            "size": bytes.len(),
        }))
    }
}

/// `ListGroupFiles` — 列出群资源区文件清单。
struct ListGroupFilesTool {
    chat: Arc<GroupChatService>,
    group_id: String,
}

impl AgentTool for ListGroupFilesTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ListGroupFiles".into(),
            description: Some(
                "List files shared in the group's resource area (path, name, size, uploader)."
                    .into(),
            ),
            input_schema: json!({ "type": "object", "properties": {} }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("agent")
    }

    fn execute(
        &self,
        _call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = self.run().await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

impl ListGroupFilesTool {
    /// 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
    async fn run(&self) -> Result<Value, String> {
        let items = self
            .chat
            .square_ref()
            .list_resources(&group_folder(&self.group_id))
            .await?;
        Ok(json!({ "files": items }))
    }
}

#[cfg(test)]
#[path = "group_tools_tests.rs"]
mod tests;
