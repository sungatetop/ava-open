//! ComfyUI 连接服务：连接配置读取 / 密钥 / 工作流库 / 启用表 / 执行编排
//!（设计文档 `comfyui-connection-module-design.md` §4–§6）。
//!
//! 职责边界：
//! - 连接配置读 `app-settings.json` 的 `comfy` 分节（读写复用 `/v1/settings`），
//!   token 存 `secrets.json`（键 `comfy:api_token`），本服务按需构造 [`ComfyClient`]；
//! - 工作流库落 `<data_dir>/comfy/workflows/`（api 格式，经 `import_workflow` 脱敏），
//!   启用表落 `<data_dir>/comfy/workflow-tools.json`（tmp+rename 原子写，缺失视为全不启用，
//!   导入不自动启用）；
//! - 参数目录复用 `ava_comfy::build_param_catalog`（数据流识别，§6.1）。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine;
use serde_json::{json, Map, Value};

use ava_comfy::{
    build_param_catalog, coerce_string_number, detect_format, import_workflow, json_type_label,
    run_named, sanitize_model_name, scan_workflows_dir, ui_to_api, CatalogParam, ComfyClient,
    ComfyConfig, ComfyError, MediaInput, MediaType, NamedMedia, NamedValue, OutputKind, ParamKind,
    ProgressFn, RunRequest, RunResult, ScalarKind, WorkflowFormat,
};

use crate::app_settings::AppSettings;
use crate::secrets::{SecretStore, COMFY_TOKEN_KEY};

/// 前端回传「保持既有 token」的哨兵（与 telemetry 分节 `__masked__` 一致）。
const TOKEN_MASKED: &str = "__masked__";

/// ComfyUI 连接服务（无内部可变状态：配置实时读 `AppSettings` 缓存，启用表即读即写）。
#[derive(Clone)]
pub struct ComfyService {
    /// 数据子根 `<data_dir>/comfy`。
    root: PathBuf,
    app_settings: AppSettings,
    secrets: Arc<Mutex<SecretStore>>,
}

impl ComfyService {
    pub fn new(
        data_dir: &Path,
        app_settings: AppSettings,
        secrets: Arc<Mutex<SecretStore>>,
    ) -> Self {
        Self {
            root: data_dir.join("comfy"),
            app_settings,
            secrets,
        }
    }

    /// 工作流库目录（`<data_dir>/comfy/workflows`）。
    pub(crate) fn workflows_dir(&self) -> PathBuf {
        self.root.join("workflows")
    }

    /// 启用表文件路径。
    fn tools_file(&self) -> PathBuf {
        self.root.join("workflow-tools.json")
    }

    /// 本地工作流文件路径（已脱敏名）。
    fn workflow_path(&self, name: &str) -> PathBuf {
        self.workflows_dir().join(format!("{name}.json"))
    }

    /// 执行产物归档目录（`<data_dir>/comfy/artifacts`；已加入 files API 允许根，
    /// 前端经 `/v1/files/base64` 预览）。pub：routes（bin 侧）与 lib 侧分属
    /// 不同编译单元，`pub(crate)` 不可见。
    pub fn artifacts_dir(&self) -> PathBuf {
        self.root.join("artifacts")
    }

    /// 一次性迁移历史版本遗留的创作侧 ComfyUI 工作流库。
    ///
    /// 供应商形态的 comfyui 已退役，其工作流库曾落 `<data_dir>/creative/comfyui/workflows`。
    /// 此处把其中的 `*.json` 并入连接模块工作流库（`<data_dir>/comfy/workflows`）：
    /// 同名文件跳过（以连接模块为准），完成后写入 marker，避免后续增删被重复迁移覆盖。
    /// pub：调用方在 bin 侧 main，与 lib 分属不同编译单元，`pub(crate)` 不可见。
    pub fn migrate_legacy_workflows(&self) {
        let marker = self.root.join(".legacy-migrated");
        if marker.exists() {
            return;
        }
        let Some(legacy_dir) = self
            .root
            .parent()
            .map(|data_dir| data_dir.join("creative").join("comfyui").join("workflows"))
        else {
            return;
        };
        let entries = match std::fs::read_dir(&legacy_dir) {
            Ok(entries) => entries,
            // 源目录不存在（从未以供应商形态使用过 comfyui）：直接落 marker 终止后续检查。
            Err(_) => {
                let _ = std::fs::write(&marker, b"done");
                return;
            }
        };
        let target_dir = self.workflows_dir();
        let _ = std::fs::create_dir_all(&target_dir);
        let mut copied = 0usize;
        let mut skipped = 0usize;
        for entry in entries.filter_map(std::result::Result::ok) {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(name) = path.file_name() else {
                continue;
            };
            let target = target_dir.join(name);
            if target.exists() {
                skipped += 1;
                continue;
            }
            match std::fs::copy(&path, &target) {
                Ok(_) => copied += 1,
                Err(e) => tracing::warn!("迁移遗留 ComfyUI 工作流 {} 失败: {e}", path.display()),
            }
        }
        let _ = std::fs::write(&marker, b"done");
        if copied > 0 || skipped > 0 {
            tracing::info!(
                "已迁移遗留 ComfyUI 工作流：并入 {copied} 个，同名跳过 {skipped} 个（来源：{}）",
                legacy_dir.display()
            );
        }
    }

    /// ComfyUI 连接是否启用（设置页开关；关闭时端点 409、工具不注册）。
    pub fn enabled(&self) -> bool {
        self.app_settings
            .comfy()
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// 实例根地址（空串回退默认 `http://127.0.0.1:8188`）。
    pub fn base_url(&self) -> String {
        let comfy = self.app_settings.comfy();
        let raw = comfy
            .get("base_url")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let trimmed = raw.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            "http://127.0.0.1:8188".into()
        } else {
            trimmed.to_string()
        }
    }

    /// 密钥库中的实例 API token（可选；按当前座位分区读取）。
    pub fn token(&self) -> Option<String> {
        let partition = self.app_settings.partition();
        self.secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_in(&partition, COMFY_TOKEN_KEY)
    }

    /// 连接快照（`{enabled, base_url, has_token}`；token 值永不出服务端）。
    pub fn connection(&self) -> Value {
        json!({
            "enabled": self.enabled(),
            "base_url": self.base_url(),
            "has_token": self.token().is_some(),
        })
    }

    /// 更新连接配置：`{enabled?, base_url?, token?}`；token 走密钥存储
    ///（`__masked__` 哨兵保持既有值，空串清除）。返回更新后的连接快照。
    pub fn update_connection(&self, body: &Value) -> Result<Value, String> {
        let obj = body.as_object().ok_or("请求体须为 JSON 对象")?;
        let mut patch = Map::new();
        if let Some(enabled) = obj.get("enabled") {
            if !enabled.is_boolean() {
                return Err("enabled 必须为布尔".into());
            }
            patch.insert("enabled".into(), enabled.clone());
        }
        if let Some(base_url) = obj.get("base_url") {
            if !base_url.is_string() {
                return Err("base_url 必须为字符串".into());
            }
            patch.insert("base_url".into(), base_url.clone());
        }
        if !patch.is_empty() {
            self.app_settings
                .update_section("comfy", &Value::Object(patch))?;
        }
        if let Some(token) = obj.get("token").and_then(Value::as_str) {
            if token != TOKEN_MASKED {
                let partition = self.app_settings.partition();
                let mut store = self
                    .secrets
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let result = if token.is_empty() {
                    store.remove_in(&partition, COMFY_TOKEN_KEY)
                } else {
                    store.set_in(&partition, COMFY_TOKEN_KEY, token)
                };
                result.map_err(|e| format!("secret store: {e}"))?;
            }
        }
        Ok(self.connection())
    }

    /// 按当前连接配置构造客户端（token 存在时附 Bearer）。
    pub fn client(&self) -> Result<ComfyClient, ComfyError> {
        let mut cfg = ComfyConfig::new(self.base_url());
        if let Some(token) = self.token() {
            cfg = cfg.with_token(token);
        }
        ComfyClient::new(cfg)
    }

    /// 测试连接：调 `system_stats`，返回 `{ok, version, device}`。
    pub async fn test_connection(&self) -> Result<Value, ComfyError> {
        let stats = self.client()?.system_stats().await?;
        let version = stats
            .pointer("/system/comfyui_version")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let device = stats
            .pointer("/devices/0/name")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        Ok(json!({"ok": true, "version": version, "device": device}))
    }

    /// 列出本地工作流库：扫描 + 能力 + 启用标记 + 参数目录（实例不可达时
    /// 降级为无枚举值域的目录，媒体/种子/文本分类不受影响）。
    pub async fn list_workflows(&self) -> Result<Value, ComfyError> {
        let models = scan_workflows_dir(&self.workflows_dir())?;
        let enabled = self.enabled_names();
        let object_info = self.try_object_info().await;
        let items: Vec<Value> = models
            .iter()
            .map(|model| {
                json!({
                    "name": model.name,
                    "modality": model.modality.to_string(),
                    "has_prompt": model.has_prompt,
                    "image_input_count": model.image_input_count,
                    "has_video_input": model.has_video_input,
                    "has_audio_input": model.has_audio_input,
                    "has_size": model.has_size,
                    "has_seed": model.has_seed,
                    "enabled_as_tool": enabled.contains(&model.name),
                    "params": self.workflow_params(&model.name, object_info.as_ref()),
                })
            })
            .collect();
        Ok(json!({ "workflows": items }))
    }

    /// 单个工作流的工具面目录（Agent `comfy_get_workflow`）：摘要能力位 + 参数目录，
    /// 形态同 [`Self::list_workflows`] 条目。工作流不存在报错并列出库内可用名；
    /// 未启用为工具报错并列出已启用名；实例不可达时降级为无枚举值域目录。
    pub async fn workflow_tool_detail(&self, name: &str) -> Result<Value, ComfyError> {
        let models = scan_workflows_dir(&self.workflows_dir())?;
        let Some(model) = models.iter().find(|m| m.name == name) else {
            let names: Vec<&str> = models.iter().map(|m| m.name.as_str()).collect();
            return Err(ComfyError::InvalidWorkflow(format!(
                "工作流 `{name}` 不存在；库中工作流: {}",
                names.join(", ")
            )));
        };
        let enabled = self.enabled_names();
        if !enabled.iter().any(|n| n == name) {
            return Err(ComfyError::InvalidWorkflow(format!(
                "工作流 `{name}` 未启用为工具；已启用工作流: {}",
                enabled.join(", ")
            )));
        }
        let object_info = self.try_object_info().await;
        Ok(json!({
            "name": model.name,
            "modality": model.modality.to_string(),
            "has_prompt": model.has_prompt,
            "image_input_count": model.image_input_count,
            "has_video_input": model.has_video_input,
            "has_audio_input": model.has_audio_input,
            "has_size": model.has_size,
            "has_seed": model.has_seed,
            "enabled_as_tool": true,
            "params": self.workflow_params(name, object_info.as_ref()),
        }))
    }

    /// 从实例刷新工作流库：发现 → 逐个读取 → Api 直存 / Ui 转换后导入；
    /// 返回 `{imported[], skipped[], failed[{name, error}], warnings[]}`。
    /// 不改动启用表（工具启用须用户显式操作）。
    pub async fn refresh_from_instance(&self) -> Result<Value, ComfyError> {
        let client = self.client()?;
        let listing = client.list_instance_workflows().await?;
        let object_info = match client.object_info().await {
            Ok(value) => Some(value),
            Err(source) => {
                tracing::warn!(error = %source, "object_info 获取失败，UI 格式工作流无法转换");
                None
            }
        };
        let mut imported = Vec::new();
        let mut skipped = Vec::new();
        let mut failed = Vec::new();
        let mut warnings = Vec::new();
        for workflow in &listing {
            let Some(stem) = workflow.name.strip_suffix(".json") else {
                skipped.push(json!({"name": workflow.name, "reason": "非 .json 文件"}));
                continue;
            };
            match self
                .refresh_one(&client, object_info.as_ref(), &workflow.path, stem)
                .await
            {
                Ok(mut item_warnings) => {
                    warnings.append(&mut item_warnings);
                    imported.push(stem.to_string());
                }
                Err(source) => failed.push(json!({"name": stem, "error": source.to_string()})),
            }
        }
        Ok(json!({
            "imported": imported,
            "skipped": skipped,
            "failed": failed,
            "warnings": warnings,
        }))
    }

    /// 刷新单个工作流：Api 格式直存，Ui 格式经 object_info 转换后导入。
    async fn refresh_one(
        &self,
        client: &ComfyClient,
        object_info: Option<&Value>,
        path: &str,
        stem: &str,
    ) -> Result<Vec<String>, ComfyError> {
        let content = client.read_instance_workflow(path).await?;
        let api = match detect_format(&content) {
            WorkflowFormat::Api => content,
            WorkflowFormat::Ui => {
                let info = object_info.ok_or_else(|| {
                    ComfyError::InvalidWorkflow(
                        "实例 object_info 不可用，无法转换 UI 格式工作流".into(),
                    )
                })?;
                ui_to_api(&content, info)?
            }
        };
        let report = import_workflow(&self.workflows_dir(), stem, &api)?;
        Ok(report.warnings)
    }

    /// 工具启用名单（`workflow-tools.json` 中 `enabled_as_tool=true` 的项）。
    pub fn enabled_names(&self) -> Vec<String> {
        self.load_tools()
            .into_iter()
            .filter(|(_, entry)| {
                entry
                    .get("enabled_as_tool")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            })
            .map(|(name, _)| name)
            .collect()
    }

    /// 更新工作流的「作为工具提供」开关。
    pub fn set_tool_enabled(&self, name: &str, enabled: bool) -> Result<(), ComfyError> {
        let name = sanitize_model_name(name)?;
        if !self.workflow_path(&name).exists() {
            return Err(ComfyError::InvalidWorkflow(format!(
                "本地工作流不存在: {name}"
            )));
        }
        let mut tools = self.load_tools();
        if enabled {
            tools.insert(name.clone(), json!({"enabled_as_tool": true}));
        } else {
            tools.remove(&name);
        }
        self.save_tools(&tools)
    }

    /// 删除本地工作流文件并清除启用表项。
    pub fn delete_workflow(&self, name: &str) -> Result<(), ComfyError> {
        let name = sanitize_model_name(name)?;
        let path = self.workflow_path(&name);
        if !path.exists() {
            return Err(ComfyError::InvalidWorkflow(format!(
                "本地工作流不存在: {name}"
            )));
        }
        std::fs::remove_file(path)?;
        let mut tools = self.load_tools();
        tools.remove(&name);
        self.save_tools(&tools)
    }

    /// 执行工作流：JSON 请求体 → [`RunRequest`] → `run_named`，产物归档至
    /// `<data_dir>/comfy/artifacts`。返回 [`run_result_to_value`] 投影。
    pub async fn run(&self, name: &str, body: &Value) -> Result<Value, ComfyError> {
        self.run_with_progress(name, body, None).await
    }

    /// 执行工作流（带可选进度回调：工具路径上报心跳，HTTP 端点传 `None`）。
    pub async fn run_with_progress(
        &self,
        name: &str,
        body: &Value,
        on_progress: Option<ProgressFn>,
    ) -> Result<Value, ComfyError> {
        let name = sanitize_model_name(name)?;
        if !self.workflow_path(&name).exists() {
            return Err(ComfyError::InvalidWorkflow(format!(
                "本地工作流不存在: {name}"
            )));
        }
        let request = run_request_from_json(body)?;
        let client = self.client()?;
        let result = run_named(
            &client,
            &self.workflows_dir(),
            &name,
            request,
            &self.artifacts_dir(),
            on_progress,
        )
        .await?;
        Ok(run_result_to_value(result))
    }

    /// 读取工作流文件并构建参数目录（文件缺失/非法/实例不可达时降级为空目录）。
    fn workflow_params(&self, name: &str, object_info: Option<&Value>) -> Vec<Value> {
        let Ok(content) = std::fs::read_to_string(self.workflow_path(name)) else {
            return Vec::new();
        };
        let Ok(graph) = serde_json::from_str::<Value>(&content) else {
            return Vec::new();
        };
        let empty = Value::Object(Map::new());
        let info = object_info.unwrap_or(&empty);
        match build_param_catalog(&graph, info) {
            Ok(params) => params.iter().map(catalog_param_to_json).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// object_info 尝试获取（实例不可达降级 `None`，仅枚举值域缺失）。
    async fn try_object_info(&self) -> Option<Value> {
        match self.client() {
            Ok(client) => match client.object_info().await {
                Ok(value) => Some(value),
                Err(source) => {
                    tracing::warn!(error = %source, "object_info 获取失败，参数目录按无值域解析");
                    None
                }
            },
            Err(source) => {
                tracing::warn!(error = %source, "comfy client 构造失败，参数目录按无值域解析");
                None
            }
        }
    }

    /// 读取启用表（缺失/损坏视为全不启用）。
    fn load_tools(&self) -> Map<String, Value> {
        std::fs::read_to_string(self.tools_file())
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    }

    /// 原子写启用表（tmp + rename）。
    fn save_tools(&self, tools: &Map<String, Value>) -> Result<(), ComfyError> {
        let path = self.tools_file();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(tools)?)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }
}

/// 参数目录条目 → JSON（`ParamKind` 在 DTO 侧映射为字符串标签；min/max 仅
/// Int/Float 携带，缺失为 null）。
fn catalog_param_to_json(param: &CatalogParam) -> Value {
    json!({
        "name": param.name,
        "kind": kind_label(param.kind),
        "node_id": param.node_id,
        "field": param.field,
        "default": param.default,
        "options": param.options,
        "min": param.min,
        "max": param.max,
    })
}

/// 参数分类标签（前端/Agent 面展示用）。
fn kind_label(kind: ParamKind) -> &'static str {
    match kind {
        ParamKind::Media(MediaType::Image) => "image",
        ParamKind::Media(MediaType::Video) => "video",
        ParamKind::Media(MediaType::Audio) => "audio",
        ParamKind::Text => "text",
        ParamKind::Seed => "seed",
        ParamKind::Scalar(ScalarKind::Int) => "int",
        ParamKind::Scalar(ScalarKind::Float) => "float",
        ParamKind::Scalar(ScalarKind::Bool) => "bool",
        ParamKind::Scalar(ScalarKind::Enum) => "enum",
    }
}

/// 产物类别标签。
fn output_kind_label(kind: OutputKind) -> &'static str {
    match kind {
        OutputKind::Image => "image",
        OutputKind::Video => "video",
        OutputKind::Audio => "audio",
    }
}

/// [`RunResult`] → 工具/HTTP 面结果 JSON：
/// `{prompt_id, elapsed_secs, outputs[{kind, path, bytes}]}`（纯函数，便于单测）。
fn run_result_to_value(result: RunResult) -> Value {
    let outputs: Vec<Value> = result
        .outputs
        .iter()
        .map(|o| {
            json!({
                "kind": output_kind_label(o.kind),
                "path": o.path.display().to_string(),
                "bytes": o.bytes,
            })
        })
        .collect();
    json!({
        "prompt_id": result.prompt_id,
        "elapsed_secs": result.elapsed_secs,
        "outputs": outputs,
    })
}

/// JSON 请求体 → [`RunRequest`]（HTTP run 端点与 Agent 工具共用入参形态）。
///
/// 校验语义（对齐 validateArgs：绝不静默丢参）：
/// - 键缺省 → 保持缺省（沿用工作流文件原值）；
/// - 字符串数字宽松 coerce（`"42"` → 42、`"3.5"` → 3.5）；
/// - 键存在但类型不符 → 路径级报错（期望 + 实际值 + 实际 JSON 类型）。
///
/// 媒体条目：`"<path>"` 字符串简写，或 `{name?, path}` / `{name?, data, filename?}`
///（base64）。具名媒体经 `name` 定向注入槽位，无名按节点 id 序填充。
pub fn run_request_from_json(body: &Value) -> Result<RunRequest, ComfyError> {
    let obj = body
        .as_object()
        .ok_or_else(|| ComfyError::InvalidParams("run 请求体须为 JSON 对象".into()))?;
    let mut request = RunRequest::default();
    if let Some(value) = obj.get("prompt") {
        let Some(prompt) = value.as_str() else {
            return Err(param_type_error("prompt", "字符串", value));
        };
        request.prompt = Some(prompt.to_string());
    }
    if let Some(value) = obj.get("seed") {
        let Some(seed) = coerce_string_number(value).as_u64() else {
            return Err(param_type_error("seed", "非负整数", value));
        };
        request.seed = Some(seed);
    }
    if let Some(value) = obj.get("width") {
        let width = coerce_string_number(value)
            .as_u64()
            .and_then(|v| u32::try_from(v).ok());
        let Some(width) = width else {
            return Err(param_type_error("width", "非负整数", value));
        };
        request.width = Some(width);
    }
    if let Some(value) = obj.get("height") {
        let height = coerce_string_number(value)
            .as_u64()
            .and_then(|v| u32::try_from(v).ok());
        let Some(height) = height else {
            return Err(param_type_error("height", "非负整数", value));
        };
        request.height = Some(height);
    }
    if let Some(items) = obj.get("images") {
        let Some(items) = items.as_array() else {
            return Err(param_type_error("images", "数组", items));
        };
        for item in items {
            let media = media_input_from_json(item)?;
            let slot = match item.get("name") {
                Some(name) => match name.as_str() {
                    Some(text) => Some(text.to_string()),
                    None => return Err(param_type_error("images[].name", "字符串", name)),
                },
                None => None,
            };
            if let Some(slot) = slot {
                request.images.push(NamedMedia::named(slot, media));
            } else {
                request.images.push(NamedMedia::unnamed(media));
            }
        }
    }
    if let Some(value) = obj.get("video") {
        request.video = Some(media_input_from_json(value)?);
    }
    if let Some(value) = obj.get("audio") {
        request.audio = Some(media_input_from_json(value)?);
    }
    if let Some(items) = obj.get("params") {
        let Some(items) = items.as_array() else {
            return Err(param_type_error("params", "数组", items));
        };
        for item in items {
            let name = match item.get("name") {
                Some(name) => name
                    .as_str()
                    .ok_or_else(|| param_type_error("params[].name", "字符串", name))?,
                None => return Err(ComfyError::InvalidParams("params 条目缺少 name".into())),
            };
            let Some(value) = item.get("value").cloned() else {
                return Err(ComfyError::InvalidParams(format!(
                    "params 条目 `{name}` 缺少 value"
                )));
            };
            request.params.push(NamedValue {
                name: name.into(),
                value,
            });
        }
    }
    if let Some(overrides) = obj.get("overrides") {
        let Some(overrides) = overrides.as_object() else {
            return Err(param_type_error("overrides", "对象", overrides));
        };
        request.overrides = overrides.clone();
    }
    Ok(request)
}

/// 路径级参数类型错误（参数定位 + 期望语义 + 实际值 + 实际 JSON 类型）。
fn param_type_error(field: &str, expected: &str, value: &Value) -> ComfyError {
    ComfyError::InvalidParams(format!(
        "参数 `{field}` 期望{expected}，收到 {value}（{}）",
        json_type_label(value)
    ))
}

/// 媒体输入解析：路径字符串简写或 `{path}` / `{data, filename?}`（base64）。
fn media_input_from_json(value: &Value) -> Result<MediaInput, ComfyError> {
    if let Some(path) = value.as_str() {
        return Ok(MediaInput::Path(PathBuf::from(path)));
    }
    let Some(obj) = value.as_object() else {
        return Err(ComfyError::InvalidParams(
            "媒体输入须为路径字符串或 {path|data} 对象".into(),
        ));
    };
    if let Some(path) = obj.get("path").and_then(Value::as_str) {
        return Ok(MediaInput::Path(PathBuf::from(path)));
    }
    if let Some(data) = obj.get("data").and_then(Value::as_str) {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| ComfyError::InvalidParams(format!("媒体 data base64 解码失败: {e}")))?;
        let filename = obj
            .get("filename")
            .and_then(Value::as_str)
            .unwrap_or("upload.bin")
            .to_string();
        return Ok(MediaInput::Bytes {
            data: bytes,
            filename,
        });
    }
    Err(ComfyError::InvalidParams(
        "媒体输入须提供 path 或 data（base64）".into(),
    ))
}

#[cfg(test)]
#[path = "comfy_service_tests.rs"]
mod tests;
