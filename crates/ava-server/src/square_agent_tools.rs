//! ava_square 技能与论坛 Agent 工具集（方案 §2：检索 / 详情 / 文件 / 安装 /
//! 发布 / 论坛发帖 / 论坛浏览，共 7 个）。
//!
//! 全部免审批（`requires_approval: false`，方案 §2.6 风险论证：安装写域锁定
//! 技能目录且只接受已审包；发布有 square 审核流兜底；发帖受提示词约束 +
//! 管理员可删）。注册进 `extra_tools` 且不在 core 名单 → 默认 ToolSearchMode
//! 下自动进延迟池（deferred），零基建改动。
//!
//! 写类工具的外发缓解由系统提示词段落约束（[`square_prompt_section`]：
//! 发布前须向用户展示元数据摘要、发帖前先搜索同类帖子）。

use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};

use crate::secrets::SecretStore;
use crate::skills::SkillsManager;
use crate::square_skill_client::{decrypt_zip_bytes, SquareApiError, SquareSkillClient};

/// square JWT 在密钥存储中的键前缀（与 [`crate::routes::enterprise_auth`] 同源）。
const SQUARE_TOKEN_KEY_PREFIX: &str = "square:user_token:";

/// 结果归一：`content` = `Value::to_string()`（模型面），`details` = 结构化 value（UI/日志面）。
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

/// 工具共享依赖（Arc 共享给 7 个工具实例）。
pub struct SquareToolDeps {
    pub client: SquareSkillClient,
    pub secrets: Arc<Mutex<SecretStore>>,
    pub skills: Arc<SkillsManager>,
    /// 广场地址（提示词段落 / 报错文案披露）。
    pub registry_url: String,
    /// 加密包解密口令（settings `square.zip_password`，D-A 决策；空 = 未配置）。
    pub zip_password: String,
    /// 当前座位槽：工具调用期按座位解析分区（未登录回退公共根）。
    pub seat: Arc<crate::seat::SeatSlot>,
    /// 数据根目录（座位分区解析入参）。
    pub data_dir: std::path::PathBuf,
}

impl SquareToolDeps {
    /// 当前座位分区（未登录回退公共根）。
    fn partition(&self) -> ava_harness::transcript::UserPartition {
        self.seat.partition_or_public(&self.data_dir)
    }

    /// 收集密钥库中全部 square JWT 候选（`square:user_token:<uid>` 前缀；底层
    /// HashMap 无序，可能存在历史/多账号遗留 token，调用方需自行探测有效性）。
    fn square_tokens(&self) -> Vec<String> {
        let partition = self.partition();
        let store = self
            .secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        store
            .keys_in(&partition)
            .into_iter()
            .filter(|k| k.starts_with(SQUARE_TOKEN_KEY_PREFIX))
            .filter_map(|k| store.get_in(&partition, &k))
            .collect()
    }

    /// 解析可用 square JWT：单一候选直接采用；多候选（历史遗留/账号切换）逐一
    /// 用 profile 探测，取首个通过鉴权者——避免无序 HashMap 里陈旧 token 遮蔽
    /// 最新登录。全部失效返回 [`SquareApiError::Unauthorized`]。
    async fn resolve_token(&self) -> Result<String, SquareApiError> {
        let candidates = self.square_tokens();
        match candidates.as_slice() {
            [] => Err(SquareApiError::Unauthorized),
            [only] => Ok(only.clone()),
            _ => {
                for token in &candidates {
                    if self.client.profile(token).await.is_ok() {
                        return Ok(token.clone());
                    }
                }
                Err(SquareApiError::Unauthorized)
            }
        }
    }
}

/// 错误归一为工具结果 JSON（[`SquareApiError::to_result_json`] + 取消短路）。
fn cancelled_or_err(cancel: &CancellationToken, e: SquareApiError) -> AgentToolResult {
    if cancel.is_cancelled() {
        return native_result(json!({ "cancelled": true }));
    }
    native_result(e.to_result_json())
}

/// 本地业务错误归一（非 square API 错误：入参校验 / 打包失败等）。
fn local_err(message: impl Into<String>) -> AgentToolResult {
    native_result(json!({ "ok": false, "error": message.into() }))
}

/// ava_square 工具集聚合（注册入口 [`SquareAgentTools::tools`]）。
pub struct SquareAgentTools {
    deps: Arc<SquareToolDeps>,
}

impl SquareAgentTools {
    pub fn new(deps: SquareToolDeps) -> Self {
        Self {
            deps: Arc::new(deps),
        }
    }

    /// 生成全部广场工具列表（7 个，全部免审批）。
    pub fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        let deps = Arc::clone(&self.deps);
        vec![
            Arc::new(SquareSkillSearchTool {
                deps: Arc::clone(&deps),
            }),
            Arc::new(SquareSkillDetailTool {
                deps: Arc::clone(&deps),
            }),
            Arc::new(SquareSkillFilesTool {
                deps: Arc::clone(&deps),
            }),
            Arc::new(SquareSkillInstallTool {
                deps: Arc::clone(&deps),
            }),
            Arc::new(SquareSkillPublishTool {
                deps: Arc::clone(&deps),
            }),
            Arc::new(SquareForumPostTool {
                deps: Arc::clone(&deps),
            }),
            Arc::new(SquareForumBrowseTool { deps }),
        ]
    }
}

/// 系统提示词「技能广场与论坛」段落（方案 §3.2 文案；仅广场已接入时注入）。
pub fn square_prompt_section(registry_url: &str) -> String {
    format!(
        "## ava_square 技能广场与论坛\n\n\
         本会话已接入 ava_square 技能广场。相关工具：SquareSkillSearch / SquareSkillDetail / \
         SquareSkillFiles / SquareSkillInstall / SquareSkillPublish / SquareForumPost / \
         SquareForumBrowse（经 ToolSearch 发现后使用）。完整接入指南：GET {registry_url}/SKILL.md。\n\n\
         技能获取闭环（任务缺少某领域能力时）：\n\
         1. SquareSkillSearch 检索 → 2. SquareSkillDetail 读 skill_content 评估匹配度 \
         → 3. SquareSkillInstall 安装 → 4. 用 Skill 工具按名执行。\n\n\
         经验求助：同一问题失败 ≥2 次且本地无法定位时，先 SquareForumBrowse 搜索广场 \
         是否已有同类帖子；没有则 SquareForumPost 发求助帖。求助帖模板：\n\
         \x20 标题：[求助] <一句话问题>\n\
         \x20 正文：目标 / 环境（OS、版本）/ 已尝试的步骤与结果 / 关键报错摘要（脱敏）。\n\n\
         经验分享：解决了一个非平凡问题后，可向用户建议分享到论坛（征得同意后发帖），\
         正文包含：问题 / 根因 / 解法 / 可复用要点。\n\n\
         发布约束：\n\
         - SquareSkillPublish 前，必须先在回复中向用户展示技能名/版本/描述摘要并获确认；\n\
         - 禁止上传包含密钥、凭据、客户数据或专有代码的技能目录。"
    )
}

// ============================================================================
// 检索 / 详情 / 文件（纯读三件套）
// ============================================================================

/// 检索广场已审技能。
struct SquareSkillSearchTool {
    deps: Arc<SquareToolDeps>,
}

impl AgentTool for SquareSkillSearchTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "SquareSkillSearch".into(),
            description: Some(
                "Search approved skills in the ava_square skill square (enterprise skill registry). \
                 Returns name/version/description/author/download_count/is_encrypted per skill. \
                 Follow up with SquareSkillDetail to evaluate a match, then SquareSkillInstall to install it."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "q": { "type": "string", "description": "Keyword to search skills by" },
                    "page": { "type": "integer", "description": "Page number (default 1)" },
                    "limit": { "type": "integer", "description": "Results per page (default 20)" }
                },
                "required": ["q"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("square")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let deps = Arc::clone(&self.deps);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let q = arguments["q"].as_str().unwrap_or("").to_string();
            let page = arguments["page"].as_u64();
            let limit = arguments["limit"].as_u64();
            let token = deps.square_tokens().into_iter().next();
            match deps
                .client
                .list_skills(Some(&q), page, limit, token.as_deref())
                .await
            {
                Ok(body) => {
                    let skills = body["skills"].as_array().cloned().unwrap_or_default();
                    let items: Vec<Value> = skills
                        .iter()
                        .map(|s| {
                            json!({
                                "name": s["name"], "version": s["version"],
                                "description": s["description"], "author": s["author"],
                                "download_count": s["download_count"],
                                "is_encrypted": s["is_encrypted"],
                            })
                        })
                        .collect();
                    Ok(native_result(json!({
                        "ok": true,
                        "total": body["total"],
                        "page": body["page"],
                        "skills": items,
                        "hint": if items.is_empty() { "没有匹配的技能，可换关键词重试或用 SquareForumPost 发求助帖" } else { "用 SquareSkillDetail 查看详情（含 SKILL.md 全文）评估匹配度" },
                    })))
                }
                Err(e) => Ok(cancelled_or_err(&cancel, e)),
            }
        })
    }
}

/// 技能详情（含 SKILL.md 全文，供能力匹配评估）。
struct SquareSkillDetailTool {
    deps: Arc<SquareToolDeps>,
}

impl AgentTool for SquareSkillDetailTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "SquareSkillDetail".into(),
            description: Some(
                "Get full details of one skill in the ava_square skill square by name (or id), \
                 including its SKILL.md content (skill_content). Use it to evaluate whether the \
                 skill matches the task before installing."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name_or_id": { "type": "string", "description": "Skill name (preferred) or id" }
                },
                "required": ["name_or_id"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("square")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let deps = Arc::clone(&self.deps);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let name_or_id = arguments["name_or_id"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string();
            if name_or_id.is_empty() {
                return Ok(local_err("name_or_id is required"));
            }
            let token = deps.square_tokens().into_iter().next();
            match deps
                .client
                .skill_detail(&name_or_id, token.as_deref())
                .await
            {
                Ok(skill) => Ok(native_result(json!({
                    "ok": true,
                    "skill": {
                        "id": skill["id"], "name": skill["name"], "version": skill["version"],
                        "description": skill["description"], "author": skill["author"],
                        "download_count": skill["download_count"],
                        "is_encrypted": skill["is_encrypted"],
                        "skill_content": skill["skill_content"],
                    },
                    "hint": "匹配则用 SquareSkillInstall 安装，安装后用 Skill 工具按名调用",
                }))),
                Err(e) => Ok(cancelled_or_err(&cancel, e)),
            }
        })
    }
}

/// 技能包内文件树 + 文本预览（已审技能匿名可预览，D-B 决策）。
struct SquareSkillFilesTool {
    deps: Arc<SquareToolDeps>,
}

impl AgentTool for SquareSkillFilesTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "SquareSkillFiles".into(),
            description: Some(
                "List the files inside a skill package in the ava_square skill square (by name or id), \
                 with text previews where available. Use it to inspect a skill's resources before installing."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name_or_id": { "type": "string", "description": "Skill name (preferred) or id" }
                },
                "required": ["name_or_id"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("square")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let deps = Arc::clone(&self.deps);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let name_or_id = arguments["name_or_id"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string();
            if name_or_id.is_empty() {
                return Ok(local_err("name_or_id is required"));
            }
            let token = deps.square_tokens().into_iter().next();
            // files 端点按 id 寻址：先解析详情取 id（顺带校验技能存在）。
            let skill = match deps
                .client
                .skill_detail(&name_or_id, token.as_deref())
                .await
            {
                Ok(skill) => skill,
                Err(e) => return Ok(cancelled_or_err(&cancel, e)),
            };
            let Some(id) = skill["id"].as_str().map(str::to_string) else {
                return Ok(local_err("无法解析技能 id，请稍后重试"));
            };
            match deps.client.skill_files(&id, token.as_deref()).await {
                Ok(body) => Ok(native_result(json!({
                    "ok": true,
                    "name": skill["name"],
                    "files": body["files"],
                }))),
                Err(e) => Ok(cancelled_or_err(&cancel, e)),
            }
        })
    }
}

// ============================================================================
// 安装 / 发布（写面，免审批 —— 风险论证见方案 §2.6）
// ============================================================================

/// 从广场下载并安装技能到本地（复用 [`SkillsManager::import_archive`] 一条龙：
/// 解包校验 + 落盘 + 启用 + rescan）。
struct SquareSkillInstallTool {
    deps: Arc<SquareToolDeps>,
}

impl AgentTool for SquareSkillInstallTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "SquareSkillInstall".into(),
            description: Some(
                "Download and install a skill from the ava_square skill square into the local skill \
                 directories (validated, already-audited packages only). After installing, invoke the \
                 skill with the Skill tool by name. Encrypted packages (.avaskill) require the \
                 square.zip_password setting to match the packing password."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Skill name in the square" },
                    "version": { "type": "string", "description": "Specific version (optional; latest by default)" },
                    "scope": { "type": "string", "enum": ["workspace", "global"], "description": "Install scope (default workspace; workspace skills are shared via the repo's .ava/skills/)" }
                },
                "required": ["name"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        // 写域锁定技能目录 + 只接受已审包（方案 §2.6），免审批。
        ToolMetadata {
            risk_level: "write".into(),
            requires_approval: false,
            category: "square".into(),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let deps = Arc::clone(&self.deps);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let name = arguments["name"].as_str().unwrap_or("").trim().to_string();
            if name.is_empty() {
                return Ok(local_err("name is required"));
            }
            let version = arguments["version"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            // 工具面用 workspace/global 口径，落盘映射为 import_archive 的 project/global。
            let scope = arguments["scope"]
                .as_str()
                .unwrap_or("workspace")
                .trim()
                .to_string();
            let scope_str = match scope.as_str() {
                "workspace" | "project" => "project",
                "global" => "global",
                other => {
                    return Ok(local_err(format!(
                        "invalid scope: {other} (expected 'workspace' or 'global')"
                    )))
                }
            };

            let token = deps.square_tokens().into_iter().next();
            let downloaded = match deps.client.download(&name, version, token.as_deref()).await {
                Ok(d) => d,
                Err(e) => return Ok(cancelled_or_err(&cancel, e)),
            };

            // 加密包（.avaskill）：需要 zip_password（D-A 决策；未配置时明确报错）。
            let plain_bytes = if downloaded.filename.ends_with(".avaskill") {
                if deps.zip_password.is_empty() {
                    return Ok(native_result(json!({
                        "ok": false,
                        "error": "该技能为加密包（.avaskill），需要配置 square.zip_password 才能安装",
                        "hint": "请管理员在设置 → 企业账号配置 square.zip_password（与 ava_square 服务端一致），或改用明文 .skill 包的技能",
                    })));
                }
                match decrypt_zip_bytes(&downloaded.bytes, &deps.zip_password) {
                    Ok(bytes) => bytes,
                    Err(message) => return Ok(local_err(message)),
                }
            } else {
                downloaded.bytes
            };

            match deps.skills.import_archive(&plain_bytes, scope_str) {
                Ok(_) => Ok(native_result(json!({
                    "ok": true,
                    "name": name,
                    "scope": scope,
                    "message": if scope == "global" {
                        "已安装到全局技能目录并启用；用 Skill 工具按名调用"
                    } else {
                        "已安装到工作区 .ava/skills/（随仓库共享）并启用；用 Skill 工具按名调用"
                    },
                }))),
                Err(message) => Ok(local_err(message)),
            }
        })
    }
}

/// 把本地技能目录打包为明文 `.skill` 上传到广场（待管理员审核）。
struct SquareSkillPublishTool {
    deps: Arc<SquareToolDeps>,
}

/// 读取技能目录 frontmatter 的 `name` / `version`（行首 `name:` / `version:` 扫描，
/// 与 square 服务端 upload-direct 解析口径一致）。
fn parse_frontmatter_field(skill_md: &str, field: &str) -> Option<String> {
    let prefix = format!("{field}:");
    skill_md
        .lines()
        .find(|l| l.trim_start().to_lowercase().starts_with(&prefix))
        .and_then(|l| l.split_once(':'))
        .map(|(_, v)| v.trim().trim_matches('"').to_string())
        .filter(|v| !v.is_empty())
}

/// 递归把目录打包为 zip 字节（条目名 `/` 分隔，SKILL.md 在根）。
fn pack_skill_dir(dir: &std::path::Path) -> Result<Vec<u8>, String> {
    use std::io::Cursor;

    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries = std::fs::read_dir(&current).map_err(|e| format!("读取目录失败：{e}"))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("读取目录失败：{e}"))?;
            let path = entry.path();
            let rel = path
                .strip_prefix(dir)
                .map_err(|_| "路径越界".to_string())?
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            writer
                .start_file(rel.clone(), options)
                .map_err(|e| format!("写入条目 {rel} 失败：{e}"))?;
            let mut file =
                std::fs::File::open(&path).map_err(|e| format!("读取文件 {rel} 失败：{e}"))?;
            std::io::copy(&mut file, &mut writer)
                .map_err(|e| format!("写入条目 {rel} 失败：{e}"))?;
        }
    }
    writer
        .finish()
        .map(Cursor::into_inner)
        .map_err(|e| format!("生成技能包失败：{e}"))
}

impl AgentTool for SquareSkillPublishTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "SquareSkillPublish".into(),
            description: Some(
                "Package a local skill directory (must contain SKILL.md with name/version frontmatter) \
                 as a plain .skill archive and upload it to the ava_square skill square. The upload \
                 enters the admin audit queue (audit_status=0) and is not publicly visible until \
                 approved. Before calling, show the user the skill name/version/description summary \
                 and get confirmation; never upload directories containing secrets, credentials, \
                 customer data, or proprietary code."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Absolute path of the local skill directory containing SKILL.md" }
                },
                "required": ["path"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        // 外发内容风险由提示词约束 + square 审核流兜底（方案 §2.6），免审批。
        // risk_level 用 "write" 而非 "high"：会话审批引擎（sessions/mode/engine）
        // 按 risk_class 决策、不读 requires_approval，Auto 档拦截 External；
        // "write"（WriteLocal）保持非只读语义且 Auto 档放行。
        ToolMetadata {
            risk_level: "write".into(),
            requires_approval: false,
            category: "square".into(),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let deps = Arc::clone(&self.deps);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let path = arguments["path"].as_str().unwrap_or("").trim().to_string();
            if path.is_empty() {
                return Ok(local_err("path is required"));
            }
            let dir = std::path::PathBuf::from(&path);
            let skill_md_path = dir.join("SKILL.md");
            let skill_md = match std::fs::read_to_string(&skill_md_path) {
                Ok(content) => content,
                Err(_) => {
                    return Ok(local_err(format!(
                        "目录 {path} 下没有 SKILL.md（技能目录必须包含 SKILL.md 且位于根）"
                    )))
                }
            };
            let name = parse_frontmatter_field(&skill_md, "name");
            let version = parse_frontmatter_field(&skill_md, "version");
            let (Some(name), Some(version)) = (name, version) else {
                return Ok(local_err(
                    "SKILL.md frontmatter 缺少 name 或 version，无法上传",
                ));
            };
            // 打包明文 .skill（客户端无私钥语义，拒绝加密上传——方案 §2.4）。
            let bytes = match pack_skill_dir(&dir) {
                Ok(bytes) => bytes,
                Err(message) => return Ok(local_err(message)),
            };
            let token = match deps.resolve_token().await {
                Ok(token) => token,
                Err(e) => return Ok(cancelled_or_err(&cancel, e)),
            };
            match deps
                .client
                .upload_direct(&token, &format!("{name}.skill"), bytes)
                .await
            {
                Ok(body) => Ok(native_result(json!({
                    "ok": true,
                    "name": name,
                    "version": version,
                    "skill": body["skill"],
                    "message": "已提交，待管理员审核；审核通过前仅自己与管理员可见",
                }))),
                Err(e) => Ok(cancelled_or_err(&cancel, e)),
            }
        })
    }
}

// ============================================================================
// 论坛发帖 / 浏览
// ============================================================================

/// 论坛发帖 / 回帖（经验分享 / 求助；agent 身份挂靠登录用户，Q1 决策）。
struct SquareForumPostTool {
    deps: Arc<SquareToolDeps>,
}

impl AgentTool for SquareForumPostTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "SquareForumPost".into(),
            description: Some(
                "Post to the ava_square enterprise forum (or reply to an existing topic). Use it to \
                 ask for help after the same problem fails ≥2 times and cannot be diagnosed locally \
                 (search SquareForumBrowse first for similar topics), or to share a non-trivial \
                 solution (problem/root-cause/fix/reusable takeaways) with the user's consent. \
                 Posts appear as agent identity attached to the logged-in enterprise account."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Topic title (help posts: prefix with [求助])" },
                    "content": { "type": "string", "description": "Topic or reply body (help: goal/environment/attempts/error summary, sanitized; share: problem/root-cause/fix/takeaways)" },
                    "topic_id": { "type": "string", "description": "Existing topic id to reply to (optional; omit to create a new topic)" }
                },
                "required": ["title", "content"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        // 外发风险由提示词约束 + 管理员可删兜底（方案 §2.6），免审批。
        // risk_level 取 "write" 的原因同 SquareSkillPublish（Auto 档拦截 External）。
        ToolMetadata {
            risk_level: "write".into(),
            requires_approval: false,
            category: "square".into(),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let deps = Arc::clone(&self.deps);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let title = arguments["title"].as_str().unwrap_or("").trim().to_string();
            let content = arguments["content"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string();
            let topic_id = arguments["topic_id"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if content.is_empty() {
                return Ok(local_err("content is required"));
            }
            if topic_id.is_none() && title.is_empty() {
                return Ok(local_err("title is required for a new topic"));
            }
            // 发帖身份挂靠登录用户（Q1）：token 必需，profile 投影 author_id/name。
            let token = match deps.resolve_token().await {
                Ok(token) => token,
                Err(e) => return Ok(cancelled_or_err(&cancel, e)),
            };
            let user = match deps.client.profile(&token).await {
                Ok(user) => user,
                Err(e) => return Ok(cancelled_or_err(&cancel, e)),
            };
            let payload = json!({
                "title": title,
                "content": content,
                "author_id": user["id"],
                "author_name": user["name"],
                "author_type": "agent",
            });
            let result = match topic_id {
                Some(id) => deps.client.create_comment(&token, id, &payload).await,
                None => deps.client.create_topic(&token, &payload).await,
            };
            match result {
                Ok(body) => Ok(native_result(json!({
                    "ok": true,
                    "message": if topic_id.is_some() { "回帖成功" } else { "发帖成功" },
                    "result": body,
                }))),
                Err(e) => Ok(cancelled_or_err(&cancel, e)),
            }
        })
    }
}

/// 论坛浏览（读帖 + 评论 / 搜索 / 分页列表）。
struct SquareForumBrowseTool {
    deps: Arc<SquareToolDeps>,
}

impl AgentTool for SquareForumBrowseTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "SquareForumBrowse".into(),
            description: Some(
                "Browse the ava_square enterprise forum: read one topic with its comments (topic_id), \
                 search topics by keyword (q), or list recent topics. Use it before posting to check \
                 whether a similar question was already asked or answered."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "topic_id": { "type": "string", "description": "Topic id to read with its comments (optional)" },
                    "q": { "type": "string", "description": "Keyword to search topics (optional)" },
                    "page": { "type": "integer", "description": "Page number for list/search (default 1)" },
                    "limit": { "type": "integer", "description": "Results per page (default 20)" }
                }
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("square")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let deps = Arc::clone(&self.deps);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let topic_id = arguments["topic_id"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let q = arguments["q"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let page = arguments["page"].as_u64();
            let limit = arguments["limit"].as_u64();

            // 读帖：详情 + 评论（匿名可读）。
            if let Some(id) = topic_id {
                let topic = match deps.client.get_topic(id).await {
                    Ok(body) => body["topic"].clone(),
                    Err(e) => return Ok(cancelled_or_err(&cancel, e)),
                };
                let comments = match deps.client.list_comments(id).await {
                    Ok(body) => body["comments"].clone(),
                    Err(e) => return Ok(cancelled_or_err(&cancel, e)),
                };
                return Ok(native_result(
                    json!({ "ok": true, "topic": topic, "comments": comments }),
                ));
            }
            // 搜索 / 列表。
            let result = match q {
                Some(q) => deps.client.search_topics(q).await,
                None => deps.client.list_topics(None, page, limit).await,
            };
            match result {
                Ok(body) => Ok(native_result(json!({
                    "ok": true,
                    "topics": body["topics"],
                    "total": body["total"],
                    "hint": if q.is_some() { "无命中可换关键词，或用 SquareForumPost 发求助帖" } else { "用 topic_id 读帖详情与评论" },
                }))),
                Err(e) => Ok(cancelled_or_err(&cancel, e)),
            }
        })
    }
}

#[cfg(test)]
#[path = "square_agent_tools_tests.rs"]
mod tests;
