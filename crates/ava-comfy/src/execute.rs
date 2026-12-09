//! 统一执行编排：标准参数注入 + 寻址覆盖 → 上传 → 提交 → 轮询终态 → 产物归档。
//!
//! 执行模型（设计文档 §4.1，「文件直跑」模式）：工作流文件即接口，
//! 未覆盖的一切保持文件原值；标准参数（prompt/images/video/audio/seed/latent
//! 尺寸）按 class_type 自动识别，其余用 `node_id.field` 寻址覆盖（显式覆盖
//! 优先级最高，最后应用）。

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::catalog;
use crate::client::{ComfyClient, UploadedImage};
use crate::convert;
use crate::error::ComfyError;
use crate::graph;
use crate::history::{self, OutputKind, TerminalStatus};

/// 执行进度回调（owned，跨 await 安全）：文本进 Agent 工具的
/// `ToolPartial` 流（HTTP run 端点传 `None`）。
pub type ProgressFn = Arc<dyn Fn(&str) + Send + Sync>;

/// 心跳间隔：轮询循环内进度上报的最小间隔（1s 轮询粒度过细）。
const HEARTBEAT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

/// 媒体输入（图片/视频/音频统一形态）。
#[derive(Debug, Clone, PartialEq)]
pub enum MediaInput {
    /// 本地媒体文件（读取后上传，文件名取自路径末段）。
    Path(PathBuf),
    /// 内存媒体字节。
    Bytes {
        /// 媒体字节。
        data: Vec<u8>,
        /// 上传文件名（含扩展名）。
        filename: String,
    },
}

/// 具名图片输入：槽位名可选（参数目录中的媒体参数名）；缺省按节点 id 序
/// 填充剩余空槽（与无名输入混用合法）。
#[derive(Debug, Clone, PartialEq)]
pub struct NamedMedia {
    /// 目标槽位名（未知名报错并列出可用名）。
    pub slot: Option<String>,
    /// 媒体数据。
    pub media: MediaInput,
}

impl NamedMedia {
    /// 按序填充的图片输入。
    pub fn unnamed(media: MediaInput) -> Self {
        Self { slot: None, media }
    }

    /// 定向注入指定槽位的图片输入。
    pub fn named(slot: impl Into<String>, media: MediaInput) -> Self {
        Self {
            slot: Some(slot.into()),
            media,
        }
    }
}

/// 具名参数覆盖：参数目录中的非媒体参数（文本/种子/数值/布尔/枚举），
/// 值类型按目录校验；优先级高于标准注入、低于显式 `overrides`。
#[derive(Debug, Clone, PartialEq)]
pub struct NamedValue {
    /// 参数名（须命中参数目录，未知名报错并列出可用名）。
    pub name: String,
    /// 覆盖值。
    pub value: Value,
}

/// 已上传媒体的服务端文件名集合（[`prepare_graph`] 注入用）。
#[derive(Debug, Default)]
struct UploadedMedia {
    /// 图片上传（与 `LoadImage` 节点序相关：具名定向，无名按序）。
    images: Vec<ImageUpload>,
    /// 视频文件名（回填 `LoadVideo.file`）。
    video: Option<String>,
    /// 音频文件名（回填 `LoadAudio.audio`）。
    audio: Option<String>,
}

/// 单个图片上传：具名时携带槽位名，经目录解析后记录槽位地址。
#[derive(Debug)]
struct ImageUpload {
    /// 请求中的槽位名（`None` = 无名按序填充）。
    slot: Option<String>,
    /// 解析出的槽位地址 `node_id.field`（具名解析产物；无名恒为 `None`）。
    slot_addr: Option<String>,
    /// 实例侧文件名。
    filename: String,
}

/// 执行请求（全部可选；未提供的项保持工作流文件原值）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunRequest {
    /// 正向提示词（注入识别到的标准 prompt 节点；缺失时回退注入参数目录
    /// 首个文本参数，见 [`prompt_injection_address`]）。
    pub prompt: Option<String>,
    /// 种子（注入所有识别到的采样器 seed 字段）。
    pub seed: Option<u64>,
    /// 显式寻址覆盖：`"node_id.field"` → 值（优先级最高）。
    pub overrides: serde_json::Map<String, Value>,
    /// 图片输入（具名定向注入对应槽位；无名按节点 id 数值序填充剩余槽位；
    /// 提供数多于空槽数报错）。
    pub images: Vec<NamedMedia>,
    /// 视频输入（注入 `LoadVideo.file`）。
    pub video: Option<MediaInput>,
    /// 音频输入（注入 `LoadAudio.audio`）。
    pub audio: Option<MediaInput>,
    /// 具名参数覆盖（按参数目录校验名称与值类型）。
    pub params: Vec<NamedValue>,
    /// latent 宽度（与 [`Self::height`] 必须同时提供或同时缺省）。
    pub width: Option<u32>,
    /// latent 高度。
    pub height: Option<u32>,
}

/// 归档产物。
#[derive(Debug, Clone)]
pub struct ArchivedOutput {
    /// 产物类别。
    pub kind: OutputKind,
    /// 本地归档路径。
    pub path: PathBuf,
    /// 产物文件大小（字节；即 `/view` 下载并落盘的字节数）。
    pub bytes: u64,
}

/// 执行结果。
#[derive(Debug, Clone)]
pub struct RunResult {
    /// 实例任务 id（可用于 `/interrupt` 取消或 `/history` 追查）。
    pub prompt_id: String,
    /// 全量归档产物。
    pub outputs: Vec<ArchivedOutput>,
    /// 提交到终态的总耗时（秒；产物归档下载不计入）。
    pub elapsed_secs: u64,
}

/// 按模型名执行：读取 `{workflows_dir}/{name}.json`（API 格式）后走 [`run_workflow`]。
pub async fn run_named(
    client: &ComfyClient,
    workflows_dir: &Path,
    name: &str,
    request: RunRequest,
    artifacts_dir: &Path,
    on_progress: Option<ProgressFn>,
) -> Result<RunResult, ComfyError> {
    let name = convert::sanitize_model_name(name)?;
    let path = workflows_dir.join(format!("{name}.json"));
    let content = std::fs::read_to_string(&path)?;
    let workflow: Value = serde_json::from_str(&content)?;
    run_workflow(client, workflow, request, artifacts_dir, on_progress).await
}

/// 执行一个 API 格式工作流（内部改写克隆，不污染调用方数据）。
pub async fn run_workflow(
    client: &ComfyClient,
    workflow: Value,
    request: RunRequest,
    artifacts_dir: &Path,
    on_progress: Option<ProgressFn>,
) -> Result<RunResult, ComfyError> {
    // 校验前置（3b）：顶层注入点可用性仅凭工作流文件即可判定，非法请求在
    // 媒体上传 / object_info 往返之前报错（错误左移，零网络浪费）。
    validate_injection_points(&workflow, &request)?;
    let mut uploaded = UploadedMedia::default();
    for image in &request.images {
        let uploaded_image = upload_media(client, &image.media).await?;
        uploaded.images.push(ImageUpload {
            slot: image.slot.clone(),
            slot_addr: None,
            filename: uploaded_image.name,
        });
    }
    if let Some(video) = &request.video {
        uploaded.video = Some(upload_media(client, video).await?.name);
    }
    if let Some(audio) = &request.audio {
        uploaded.audio = Some(upload_media(client, audio).await?.name);
    }
    // 具名注入：有具名图片槽位或具名参数时取 object_info 建目录解析
    //（实例不可达时降级为空 object_info——媒体/种子/文本分类不依赖值域，
    // 仅枚举值域校验降级跳过）。具名覆盖先入、显式 overrides 后入（显式优先）。
    // 顶层字段注入点集合用于双通道冲突检测（3c）。
    let standard = graph::standard_params(&workflow);
    let top_level = top_level_injection_sites(&workflow, &standard)?;
    let mut effective_overrides =
        resolve_named_overrides(client, &workflow, &mut uploaded, &request.params, &top_level)
            .await?;
    for (address, field_value) in &request.overrides {
        effective_overrides.insert(address.clone(), field_value.clone());
    }
    let graph_value = prepare_graph(
        &workflow,
        request.prompt.as_deref(),
        request.seed,
        &uploaded,
        request.width,
        request.height,
        &effective_overrides,
    )?;
    let prompt_id = client.submit(&graph_value).await?;
    let started = std::time::Instant::now();
    tracing::info!(prompt_id = %prompt_id, "comfy workflow submitted");
    if let Some(progress) = &on_progress {
        progress(&format!("已提交 ComfyUI（prompt_id {prompt_id}），等待生成…"));
    }

    let entry =
        poll_until_terminal(client, &prompt_id, on_progress.as_deref()).await?;
    let elapsed_secs = started.elapsed().as_secs();
    if let Some(progress) = &on_progress {
        progress("生成完成，正在归档产物…");
    }
    let outputs = archive_outputs(client, &entry, artifacts_dir, &prompt_id).await?;
    Ok(RunResult { prompt_id, outputs, elapsed_secs })
}

/// 纯函数：把标准参数与寻址覆盖应用到工作流克隆上（便于单测）。
///
/// `overrides` 已由调用方合并两级覆盖：具名注入（具名图片/具名参数）先入、
/// 显式 `overrides` 后入覆盖同名键（显式优先级最高）。
fn prepare_graph(
    workflow: &Value,
    prompt: Option<&str>,
    seed: Option<u64>,
    uploaded: &UploadedMedia,
    width: Option<u32>,
    height: Option<u32>,
    overrides: &serde_json::Map<String, Value>,
) -> Result<Value, ComfyError> {
    graph::validate_api_graph(workflow)?;
    let mut value = workflow.clone();
    let params = graph::standard_params(&value);
    if let Some(prompt) = prompt {
        let Some(address) = prompt_injection_address(&value, &params)? else {
            return Err(missing_prompt_error());
        };
        graph::set_field(
            &mut value,
            &address.node_id,
            &address.field,
            Value::String(prompt.to_string()),
        )?;
    }
    if let Some(seed) = seed {
        for address in &params.seeds {
            graph::set_field(
                &mut value,
                &address.node_id,
                &address.field,
                serde_json::json!(seed),
            )?;
        }
    }
    // 具名图片占用槽位按地址扣除，无名输入按节点 id 序填充剩余空槽
    //（提供数少于空槽数时只注入提供的，其余 LoadImage 保持文件原值）。
    let unnamed: Vec<&str> = uploaded
        .images
        .iter()
        .filter(|u| u.slot_addr.is_none())
        .map(|u| u.filename.as_str())
        .collect();
    let free: Vec<&graph::FieldAddress> = params
        .images
        .iter()
        .filter(|a| {
            let addr = format!("{}.{}", a.node_id, a.field);
            !uploaded
                .images
                .iter()
                .any(|u| u.slot_addr.as_deref() == Some(addr.as_str()))
        })
        .collect();
    if unnamed.len() > free.len() {
        return Err(ComfyError::InvalidWorkflow(format!(
            "图片输入数量超过工作流空闲 LoadImage 槽位数（输入 {} > 空槽 {}），请减少图片输入或用 overrides 以 `node_id.field` 寻址覆盖",
            unnamed.len(),
            free.len()
        )));
    }
    for (filename, address) in unnamed.iter().zip(&free) {
        graph::set_field(
            &mut value,
            &address.node_id,
            &address.field,
            Value::String((*filename).to_string()),
        )?;
    }
    if let Some(name) = &uploaded.video {
        let address = params.video.as_ref().ok_or_else(|| {
            ComfyError::InvalidWorkflow(
                "工作流无 LoadVideo 节点，不接受视频输入；请用 overrides 以 `node_id.field` 寻址覆盖"
                    .into(),
            )
        })?;
        graph::set_field(
            &mut value,
            &address.node_id,
            &address.field,
            Value::String(name.clone()),
        )?;
    }
    if let Some(name) = &uploaded.audio {
        let address = params.audio.as_ref().ok_or_else(|| {
            ComfyError::InvalidWorkflow(
                "工作流无 LoadAudio 节点，不接受音频输入；请用 overrides 以 `node_id.field` 寻址覆盖"
                    .into(),
            )
        })?;
        graph::set_field(
            &mut value,
            &address.node_id,
            &address.field,
            Value::String(name.clone()),
        )?;
    }
    if width.xor(height).is_some() {
        return Err(ComfyError::InvalidWorkflow(
            "width/height 需同时提供或同时缺省（latent 尺寸注入不完整）".into(),
        ));
    }
    if let (Some(w), Some(h)) = (width, height) {
        let node_id = params.size_node.as_deref().ok_or_else(|| {
            ComfyError::InvalidWorkflow(
                "工作流未识别到标准 latent 尺寸节点（Empty*Latent* 且含 width/height），请用 overrides 以 `node_id.field` 寻址覆盖"
                    .into(),
            )
        })?;
        graph::set_field(&mut value, node_id, "width", serde_json::json!(w))?;
        graph::set_field(&mut value, node_id, "height", serde_json::json!(h))?;
    }
    for (address, field_value) in overrides {
        graph::apply_override(&mut value, address, field_value.clone())?;
    }
    Ok(value)
}

/// 顶层字段注入点（双通道冲突检测用）。
#[derive(Debug, Clone, PartialEq)]
struct InjectionSite {
    /// 顶层字段名（prompt/seed/width/height）。
    field: &'static str,
    /// 注入地址 `node_id.field`。
    address: String,
}

/// 顶层 prompt 注入点（3a 语义统一）：标准 prompt 节点优先（采样器 positive
/// 引用 / 唯一 CLIPTextEncode / 唯一长文本回退），缺失时回退参数目录中首个
/// [`catalog::ParamKind::Text`] 参数（按目录序）；两处皆无返回 `None`。
///
/// 目录经 [`catalog::local_catalog`] 构建——Text 分类仅依赖字段值字面量形态
///（≥24 字节或含换行），不依赖实例值域，零网络可判。
fn prompt_injection_address(
    workflow: &Value,
    standard: &graph::StandardParams,
) -> Result<Option<graph::FieldAddress>, ComfyError> {
    if let Some(address) = &standard.prompt {
        return Ok(Some(address.clone()));
    }
    let catalog_values = catalog::local_catalog(workflow)?;
    Ok(catalog_values
        .iter()
        .find(|p| matches!(p.kind, catalog::ParamKind::Text))
        .map(|p| graph::FieldAddress {
            node_id: p.node_id.clone(),
            field: p.field.clone(),
        }))
}

/// prompt 注入点缺失的统一报错文案（前置校验与 prepare_graph 共用）。
fn missing_prompt_error() -> ComfyError {
    ComfyError::InvalidWorkflow(
        "工作流未识别到 prompt 注入点（无标准 CLIPTextEncode 节点，参数目录亦无文本参数）；请用 overrides 以 `node_id.field` 寻址覆盖"
            .into(),
    )
}

/// 顶层字段注入点集合（3c 冲突检测用）：prompt（含目录回退）/ 全部采样器
/// seed / 标准 latent 宽高。与 [`RunRequest`] 顶层字段一一对应。
fn top_level_injection_sites(
    workflow: &Value,
    standard: &graph::StandardParams,
) -> Result<Vec<InjectionSite>, ComfyError> {
    let mut sites = Vec::new();
    if let Some(address) = prompt_injection_address(workflow, standard)? {
        sites.push(InjectionSite {
            field: "prompt",
            address: format!("{}.{}", address.node_id, address.field),
        });
    }
    for address in &standard.seeds {
        sites.push(InjectionSite {
            field: "seed",
            address: format!("{}.{}", address.node_id, address.field),
        });
    }
    if let Some(node_id) = &standard.size_node {
        sites.push(InjectionSite {
            field: "width",
            address: format!("{node_id}.width"),
        });
        sites.push(InjectionSite {
            field: "height",
            address: format!("{node_id}.height"),
        });
    }
    Ok(sites)
}

/// 注入点前置校验（3b）：仅凭工作流文件本地判定全部顶层注入目标的可用性，
/// 非法请求在媒体上传与 object_info 往返之前报错。具名参数的值域/存在性
/// 校验依赖 object_info，仍在具名解析阶段执行。
fn validate_injection_points(workflow: &Value, request: &RunRequest) -> Result<(), ComfyError> {
    graph::validate_api_graph(workflow)?;
    let standard = graph::standard_params(workflow);
    if request.prompt.is_some() && prompt_injection_address(workflow, &standard)?.is_none() {
        return Err(missing_prompt_error());
    }
    if request.seed.is_some() && standard.seeds.is_empty() {
        return Err(ComfyError::InvalidWorkflow(
            "工作流未识别到采样器 seed 注入点（Sampler.seed / RandomNoise.noise_seed），请用 overrides 以 `node_id.field` 寻址覆盖"
                .into(),
        ));
    }
    if request.width.xor(request.height).is_some() {
        return Err(ComfyError::InvalidWorkflow(
            "width/height 需同时提供或同时缺省（latent 尺寸注入不完整）".into(),
        ));
    }
    if request.width.is_some() && standard.size_node.is_none() {
        return Err(ComfyError::InvalidWorkflow(
            "工作流未识别到标准 latent 尺寸节点（Empty*Latent* 且含 width/height），请用 overrides 以 `node_id.field` 寻址覆盖"
                .into(),
        ));
    }
    if request.video.is_some() && standard.video.is_none() {
        return Err(ComfyError::InvalidWorkflow(
            "工作流无 LoadVideo 节点，不接受视频输入；请用 overrides 以 `node_id.field` 寻址覆盖"
                .into(),
        ));
    }
    if request.audio.is_some() && standard.audio.is_none() {
        return Err(ComfyError::InvalidWorkflow(
            "工作流无 LoadAudio 节点，不接受音频输入；请用 overrides 以 `node_id.field` 寻址覆盖"
                .into(),
        ));
    }
    if request.images.len() > standard.images.len() {
        return Err(ComfyError::InvalidWorkflow(format!(
            "图片输入数量超过工作流 LoadImage 槽位数（输入 {} > 槽位 {}），请减少图片输入或用 overrides 以 `node_id.field` 寻址覆盖",
            request.images.len(),
            standard.images.len()
        )));
    }
    Ok(())
}

/// 双通道冲突检测（3c）：具名参数与顶层字段指向同一注入地址时显式报错，
/// 列出两条来源（避免静默以一条为准）。地址不重合的两条通道允许共存
///（注入不同字段属合法的多点覆盖）。
fn check_dual_channel_conflicts(
    catalog_values: &[catalog::CatalogParam],
    params: &[NamedValue],
    top_level: &[InjectionSite],
) -> Result<(), ComfyError> {
    for named in params {
        let Some(entry) = catalog_values.iter().find(|p| p.name == named.name) else {
            // 未知名由 named_overrides_from_catalog 报错，此处跳过。
            continue;
        };
        let address = format!("{}.{}", entry.node_id, entry.field);
        if let Some(site) = top_level.iter().find(|s| s.address == address) {
            return Err(ComfyError::InvalidParams(format!(
                "参数 `{}`（params 通道）与顶层字段 `{}` 指向同一注入点 {address}，两条通道不可同时指定；请仅保留其一（顶层字段或 params）",
                named.name, site.field
            )));
        }
    }
    Ok(())
}

/// 媒体输入上传：`/upload/image`（overwrite=true，对 mp4/wav 同样生效），回填服务端文件名。
async fn upload_media(
    client: &ComfyClient,
    input: &MediaInput,
) -> Result<UploadedImage, ComfyError> {
    match input {
        MediaInput::Path(path) => {
            let data = std::fs::read(path)?;
            let Some(filename) = path.file_name().and_then(std::ffi::OsStr::to_str) else {
                return Err(ComfyError::InvalidWorkflow(format!(
                    "媒体输入路径缺少文件名: {}",
                    path.display()
                )));
            };
            client.upload_image(data, filename).await
        }
        MediaInput::Bytes { data, filename } => client.upload_image(data.clone(), filename).await,
    }
}

/// 具名注入解析：具名图片槽位与具名参数 → 覆盖映射 + 图片槽位地址回填。
///
/// 仅在存在具名输入时取 object_info（一次）；实例不可达时降级空 object_info
///（媒体/种子/文本分类不依赖值域，仅枚举值域校验降级跳过）。
async fn resolve_named_overrides(
    client: &ComfyClient,
    workflow: &Value,
    uploaded: &mut UploadedMedia,
    params: &[NamedValue],
    top_level: &[InjectionSite],
) -> Result<serde_json::Map<String, Value>, ComfyError> {
    let needs = uploaded.images.iter().any(|u| u.slot.is_some()) || !params.is_empty();
    if !needs {
        return Ok(serde_json::Map::new());
    }
    let object_info = match client.object_info().await {
        Ok(value) => value,
        Err(source) => {
            tracing::warn!(error = %source, "object_info 获取失败，具名注入按空值域解析");
            Value::Object(serde_json::Map::new())
        }
    };
    let catalog_values = catalog::build_param_catalog(workflow, &object_info)?;
    check_dual_channel_conflicts(&catalog_values, params, top_level)?;
    named_overrides_from_catalog(&catalog_values, uploaded, params)
}

/// 具名注入解析（纯函数，便于单测）：具名图片 → 槽位地址回填 + 文件名覆盖；
/// 具名参数 → 类型校验 + 地址覆盖。未知名报错并列出可用名。
fn named_overrides_from_catalog(
    catalog_values: &[catalog::CatalogParam],
    uploaded: &mut UploadedMedia,
    params: &[NamedValue],
) -> Result<serde_json::Map<String, Value>, ComfyError> {
    let mut overrides = serde_json::Map::new();
    let image_names: Vec<&str> = catalog_values
        .iter()
        .filter(|p| matches!(p.kind, catalog::ParamKind::Media(catalog::MediaType::Image)))
        .map(|p| p.name.as_str())
        .collect();
    for upload in &mut uploaded.images {
        let Some(slot) = upload.slot.clone() else {
            continue;
        };
        let param = catalog_values
            .iter()
            .find(|p| {
                p.name == slot
                    && matches!(p.kind, catalog::ParamKind::Media(catalog::MediaType::Image))
            })
            .ok_or_else(|| {
                ComfyError::InvalidWorkflow(format!(
                    "未知的图片槽位名 `{slot}`；可用槽位: {image_names:?}"
                ))
            })?;
        let addr = format!("{}.{}", param.node_id, param.field);
        upload.slot_addr = Some(addr.clone());
        overrides.insert(addr, Value::String(upload.filename.clone()));
    }
    let available: Vec<&str> = catalog_values.iter().map(|p| p.name.as_str()).collect();
    for named in params {
        let entry = catalog_values
            .iter()
            .find(|p| p.name == named.name)
            .ok_or_else(|| {
                ComfyError::InvalidWorkflow(format!(
                    "未知的参数名 `{}`；可用参数: {available:?}",
                    named.name
                ))
            })?;
        let effective = validate_param_value(entry, &named.value)?;
        overrides.insert(format!("{}.{}", entry.node_id, entry.field), effective);
    }
    Ok(overrides)
}

/// 字符串数字宽松 coerce（`"42"` → 42、`"3.5"` → 3.5）：仅对字符串数字开洞，
/// 非字符串或解析失败原样返回克隆（类型判定交由调用方按字段语义裁决）。
pub fn coerce_string_number(value: &Value) -> Value {
    let Some(text) = value.as_str() else {
        return value.clone();
    };
    if let Ok(int) = text.parse::<u64>() {
        return serde_json::json!(int);
    }
    if let Ok(float) = text.parse::<f64>() {
        if float.is_finite() {
            return serde_json::json!(float);
        }
    }
    value.clone()
}

/// JSON 值类型标签（参数校验路径级报错文案用：string/number/…）。
pub fn json_type_label(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// 具名参数值校验（按目录分类；数值类接受字符串数字宽松 coerce，错误为
/// 路径级文案「期望 + 实际值 + 实际 JSON 类型」）。返回生效覆盖值
///（coerce 后或原样克隆），调用方须以返回值注入寻址覆盖。
fn validate_param_value(param: &catalog::CatalogParam, value: &Value) -> Result<Value, ComfyError> {
    use catalog::{ParamKind, ScalarKind};
    let mismatch = |expected: &str| {
        ComfyError::InvalidParams(format!(
            "参数 `{}` 期望{expected}，收到 {value}（{}）",
            param.name,
            json_type_label(value)
        ))
    };
    match param.kind {
        ParamKind::Media(_) => Err(ComfyError::InvalidParams(format!(
            "参数 `{}` 是媒体输入，请用 images/video/audio 字段传入",
            param.name
        ))),
        ParamKind::Text => {
            if value.is_string() {
                Ok(value.clone())
            } else {
                Err(mismatch("文本"))
            }
        }
        ParamKind::Seed => {
            let coerced = coerce_string_number(value);
            if coerced.is_u64() {
                Ok(coerced)
            } else {
                Err(mismatch("非负整数"))
            }
        }
        ParamKind::Scalar(ScalarKind::Int) => {
            let coerced = coerce_string_number(value);
            let Some(n) = coerced.as_i64() else {
                return Err(mismatch("整数"));
            };
            check_param_range(param, n as f64)?;
            Ok(coerced)
        }
        ParamKind::Scalar(ScalarKind::Float) => {
            let coerced = coerce_string_number(value);
            let Some(n) = coerced.as_f64() else {
                return Err(mismatch("数值"));
            };
            check_param_range(param, n)?;
            Ok(coerced)
        }
        ParamKind::Scalar(ScalarKind::Bool) => {
            if value.is_boolean() {
                Ok(value.clone())
            } else {
                Err(mismatch("布尔"))
            }
        }
        ParamKind::Scalar(ScalarKind::Enum) => {
            if !value.is_string() {
                return Err(mismatch("枚举字符串"));
            }
            if !param.options.is_empty() && !param.options.contains(value) {
                return Err(ComfyError::InvalidParams(format!(
                    "参数 `{}` 的值 {value} 不在枚举值域内: {:?}",
                    param.name, param.options
                )));
            }
            Ok(value.clone())
        }
    }
}

/// 数值超域校验（Int/Float，min/max 存在时）：提交前报错（错误左移，省一次
/// 实例往返），与既有枚举成员校验同层。
fn check_param_range(param: &catalog::CatalogParam, n: f64) -> Result<(), ComfyError> {
    let below = param.min.is_some_and(|min| n < min);
    let above = param.max.is_some_and(|max| n > max);
    if below || above {
        let min = param.min.map_or_else(|| "-∞".into(), |v| v.to_string());
        let max = param.max.map_or_else(|| "+∞".into(), |v| v.to_string());
        return Err(ComfyError::InvalidParams(format!(
            "参数 `{}` 的值 {n} 超出值域 [{min}, {max}]",
            param.name
        )));
    }
    Ok(())
}

/// 轮询 `/history` 直到终态（`status_str` 判定，绝不依赖 `completed`）；
/// 每 [`HEARTBEAT_INTERVAL`] 经 `on_progress` 心跳一次等待时长与队列剩余。
async fn poll_until_terminal(
    client: &ComfyClient,
    prompt_id: &str,
    on_progress: Option<&(dyn Fn(&str) + Send + Sync)>,
) -> Result<Value, ComfyError> {
    let cfg = client.config();
    let deadline = tokio::time::Instant::now() + cfg.execution_timeout;
    let started = tokio::time::Instant::now();
    let mut last_heartbeat: Option<tokio::time::Instant> = None;
    loop {
        tokio::time::sleep(cfg.poll_interval).await;
        if let Some(entry) = client.history(prompt_id).await? {
            match history::terminal_status(&entry) {
                Some(TerminalStatus::Success) => return Ok(entry),
                Some(TerminalStatus::Error) => {
                    let failure = history::execution_error(&entry).unwrap_or_else(|| {
                        history::ExecutionFailure {
                            node_type: "unknown".to_string(),
                            message: "实例返回 error 终态但未提供 execution_error 详情".to_string(),
                        }
                    });
                    return Err(ComfyError::Execution {
                        node_type: failure.node_type,
                        message: failure.message,
                    });
                }
                None => {}
            }
        }
        if let Some(progress) = on_progress {
            let now = tokio::time::Instant::now();
            if last_heartbeat.is_none_or(|last| now - last >= HEARTBEAT_INTERVAL) {
                let elapsed = now - started;
                let remaining = client.queue_remaining().await.ok();
                progress(&heartbeat_text(elapsed.as_secs(), remaining));
                last_heartbeat = Some(now);
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(ComfyError::Timeout {
                prompt_id: prompt_id.to_string(),
                secs: cfg.execution_timeout.as_secs(),
            });
        }
    }
}

/// 心跳进度文本（纯函数，便于单测）：`生成中… 已等待 42 秒`，
/// 队列剩余可查时追加 `（队列剩余 N）`。
fn heartbeat_text(elapsed_secs: u64, queue_remaining: Option<u64>) -> String {
    match queue_remaining {
        Some(remaining) => format!("生成中… 已等待 {elapsed_secs} 秒（队列剩余 {remaining}）"),
        None => format!("生成中… 已等待 {elapsed_secs} 秒"),
    }
}

/// 全量收集产物并经 `/view` 下载归档到本地目录。
async fn archive_outputs(
    client: &ComfyClient,
    entry: &Value,
    artifacts_dir: &Path,
    prompt_id: &str,
) -> Result<Vec<ArchivedOutput>, ComfyError> {
    std::fs::create_dir_all(artifacts_dir)?;
    let mut outputs = Vec::new();
    for file in history::collect_outputs(entry) {
        let bytes = client.download_view(&file).await?;
        let size = bytes.len() as u64;
        let path = artifacts_dir.join(format!("{prompt_id}_{}", file.filename));
        std::fs::write(&path, &bytes)?;
        outputs.push(ArchivedOutput {
            kind: file.kind,
            path,
            bytes: size,
        });
    }
    Ok(outputs)
}

#[cfg(test)]
#[path = "execute_tests.rs"]
mod tests;
