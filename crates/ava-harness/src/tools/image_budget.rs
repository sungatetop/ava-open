//! 图像上下文预算 — 进入模型上下文的图片统一限幅（源头瘦身）。
//!
//! 背景：部分 OpenAI 兼容网关对图像载荷的 usage 上报与其 max-len 校验口径
//! 不一致（usage 低估、校验高估），单张大图即可把下一次请求推过窗口上限
//! 而自动压缩的阈值信号毫无感知（实测 48/v1 网关一张 ~2.5MB PNG 被校验侧
//! 计 ~167k input tokens，而 usage 上报仅 ~100k）。本模块在图片进入会话
//! 上下文的入口（工具结果 / 用户附件）统一执行预算：
//!
//! - 像素 ≤ [`MAX_IMAGE_PIXELS`] 且字节 ≤ [`MAX_IMAGE_BYTES`] → 原样通过；
//! - 像素达标但字节超限 → 仅重编码压缩体积（PNG 未缩小则拍平转 JPEG q85）；
//! - 超像素预算 → 解码后按长边 1568 与像素预算缩放并重编码（缩放尺寸向下
//!   对齐，严格不超预算），返回新 data URL；
//! - 解码/解析失败 → 文本占位替换（失败降级而非请求失败，
//!   不再原样透传坏图；transcript/state 原件不动）。
//!
//! 另纳入 File / Video 重量块预算（File data URL 超 [`MAX_FILE_BYTES`] 占位、
//! data URL 视频占位）与请求体总量护栏（[`enforce_request_body_budget`]，
//! 渐进降载防请求体超过网关 16MB 上限）。
//!
//! 图像处理为 CPU 密集操作，引擎异步热路径一律使用异步包装
//! （[`budget_blocks_async`] / [`budget_messages_async`] / [`budget_media_urls_async`]，
//! 经 `spawn_blocking` 执行）；同步版本供测试与一次性入口直接调用。
//!
//! 重编码保留 ICC（仅 RGB 色彩空间）与 EXIF（含拍照方向）。
//! 职责划分：ViewImage /
//! 截图工具只负责取图，缩放由 history 插入路径（本模块）统一执行。
//!
//! 另提供请求视图内老图淘汰（[`evict_old_images`]）：历史仅保留最近
//! [`MAX_CONTEXT_IMAGES`] 张图片，更早的替换为文本占位，封顶图像累积。

use base64::Engine as _;
use image::DynamicImage;
use image::GenericImageView as _;
use image::ImageDecoder as _;
use image::ImageEncoder;

use ava_providers::types::{InputContentBlock, InputMessage};

/// 进上下文图片的像素预算（≈ Qwen 28px tile ~1.5k tokens，Claude 1568 长边
/// 约定 ~1.6k tokens 同量级）。
pub const MAX_IMAGE_PIXELS: u64 = 1_150_000;

/// 原样通过的字节上限（超过即解码重编码压缩体积）。
pub const MAX_IMAGE_BYTES: usize = 1024 * 1024;

/// 重编码时长边上限（遵循 Claude 1568 长边约定）。
const MAX_IMAGE_SIDE: u32 = 1568;

/// 请求视图内保留的最近图片数量上限（更早的图片替换为文本占位）。
///
/// 上界由网关单请求图片数限制倒推：本地网关对视觉模型逐个声明 `max_images`
/// （Qwen3.8-27B=5、GLM-5.3-Flash=1、Qwen3-VL-32B=2），历史保留 4 张为最宽松
/// 模型（5）留出当前输入再附 1 张的余量；超限请求被网关整体 400 拒绝
/// （2026-09-19 实证：恢复瘦身后的 8 图历史触发 HTTP 400 unknown error）。
pub const MAX_CONTEXT_IMAGES: usize = 4;

/// File 附件（data URL）进入模型上下文的单文件字节上限（按 base64 载荷估算
/// 解码后大小）。超限替换为文本占位（失败降级而非请求失败），
/// transcript 落盘原件不动。
pub const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;

/// 请求视图总字节护栏：发往 provider 前估算消息载荷超过该值时渐进降载。
/// DashScope 等网关对请求体有 16MB 硬上限（HTTP 400: Exceeded limit on max
/// bytes to request body），预留 25% 余量给 JSON 转义膨胀、工具 schema 与
/// 系统提示。
pub const MAX_REQUEST_BODY_BYTES: usize = 12 * 1024 * 1024;

/// 图片解码失败/损坏且无法处理时的占位（失败降级而非请求失败）。
const IMAGE_UNPROCESSABLE_PLACEHOLDER: &str = "[image omitted: too large or corrupt to process]";
/// 老图淘汰占位（历史上下文瘦身）。
const EVICTED_IMAGE_PLACEHOLDER: &str = "[image removed from earlier context to save tokens]";
const EVICTED_VIDEO_PLACEHOLDER: &str = "[video removed from earlier context to save tokens]";

/// 单张图片进入模型上下文的近似 token 成本（单图封顶，2 的幂保守取整）。
///
/// 请求视图预算管线（[`budget_data_url_checked`]）保证进入模型的图片像素
/// ≤ [`MAX_IMAGE_PIXELS`]（1.15MP）：按 Claude 口径（px/750）≈1.5k tokens，
/// 48/v1 网关实测 1-4k，本值向上保守取整到 2048，即「按像素折算 + 上限 cap」
/// 的 cap 值。估算必须面向预算后的请求视图，而非 state 中的原始 data URL——
/// 原始字节与网关实际计费无关，按字节折算会把 2.5MB 截图估成 ~167k（实际
/// 1-4k），令 preflight 误判超限误杀回合（2026-09-19 事故）。对已缩放图片
/// 采用固定单图估算（≈ 1844 tokens 一档）；
/// 历史图片数量由 [`evict_old_images`] 封顶（[`MAX_CONTEXT_IMAGES`] 张），
/// 图片总估算随之有界（≤ 8k）。实测 usage 到来后整体覆盖估算值，不累积漂移。
pub const IMAGE_TOKEN_ESTIMATE: u32 = 2_048;

/// 对内容块执行上下文预算（仅模型视图；transcript/state 原件不动）：
///
/// - Image：data URL 超预算降采样重编码；解码失败/损坏 → 文本占位（不再
///   原样透传坏图）；非 data URL（公网 URL）原样保留；
/// - Video：data URL 形式视频 → 文本占位（视频基线为公网 URL）；
/// - File：data URL 估算解码后超 [`MAX_FILE_BYTES`] → 文本占位（提示走文档
///   解析工具链），其余原样保留；
/// - ToolResult：内嵌图片逐张预算，被拒图片剔除并追加占位注记；
/// - 其余块原样保留。
pub fn budget_blocks(blocks: Vec<InputContentBlock>) -> Vec<InputContentBlock> {
    blocks
        .into_iter()
        .map(|b| match b {
            InputContentBlock::Image { image_url } => match budget_data_url_checked(&image_url) {
                Ok(url) => InputContentBlock::Image { image_url: url },
                Err(placeholder) => InputContentBlock::Text {
                    text: placeholder.to_string(),
                },
            },
            InputContentBlock::Video { video_url } if is_data_url(&video_url) => {
                InputContentBlock::Text {
                    text: "[video omitted: inline data URL videos are not supported; provide a public URL]"
                        .to_string(),
                }
            }
            InputContentBlock::File { name, file_data }
                if data_url_bytes_estimate(&file_data).is_some_and(|n| n > MAX_FILE_BYTES) =>
            {
                InputContentBlock::Text {
                    text: format!(
                        "[file '{name}' omitted: exceeds {} MB limit; use document parsing tools]",
                        MAX_FILE_BYTES / (1024 * 1024)
                    ),
                }
            }
            InputContentBlock::ToolResult(mut tr) if !tr.images.is_empty() => {
                // 小窗截图 2x 视觉放大后源图 = 2 × 物理（ADR-016 勘误）：注记的
                // physical 优先取块元数据 original_*，缺省（未放大路径）回落源图。
                let physical = tool_result_original_dims(&tr.content);
                let mut kept = Vec::with_capacity(tr.images.len());
                let mut omitted = 0usize;
                for url in std::mem::take(&mut tr.images) {
                    match budget_data_url_detailed(&url) {
                        Ok(budgeted) => {
                            // 坐标契约（ADR-016 D4）：工具结果图片被缩放时向
                            // 模型声明原始物理像素 → 请求视图像素的投影关系，
                            // 消除「在缩略图上指坐标」的系统性偏差。
                            if let Some(p) = &budgeted.projection {
                                let (ow, oh) = physical.unwrap_or(p.original);
                                tr.content.push_str(&format!(
                                    "\n[image scaled to fit context: physical {ow}x{oh} px -> request view {}x{} px; tool coordinates are physical pixels - scale proportionally when pointing on this image]",
                                    p.view.0, p.view.1
                                ));
                            }
                            kept.push(budgeted.url);
                        }
                        Err(_) => omitted += 1,
                    }
                }
                if omitted > 0 {
                    tr.content
                        .push_str(&format!("\n[{omitted} image(s) omitted: too large or corrupt to process]"));
                }
                tr.images = kept;
                InputContentBlock::ToolResult(tr)
            }
            other => other,
        })
        .collect()
}

/// 从工具结果正文解析块元数据 `original_width`/`original_height`（小窗 2x 放大
/// 截图的物理像素声明，ADR-016 勘误）。
///
/// 正文可能是 JSON，也可能已被追加占位/淘汰注记成为混合文本，故按字段定位
/// 宽松提取而非整体 JSON 解析；两字段齐全且非零才视为有效声明。
fn tool_result_original_dims(content: &str) -> Option<(u32, u32)> {
    let w = extract_u32_field(content, "original_width")?;
    let h = extract_u32_field(content, "original_height")?;
    (w > 0 && h > 0).then_some((w, h))
}

/// 在文本中定位 `"field"` 并提取其后冒号紧跟的无符号整数值（`"field": 900`）。
fn extract_u32_field(content: &str, field: &str) -> Option<u32> {
    let needle = format!("\"{field}\"");
    let rest = content.split_once(&needle)?.1.trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// 对消息列表逐条执行 [`budget_blocks`]（请求视图最终防线入口）。
pub fn budget_messages(messages: Vec<InputMessage>) -> Vec<InputMessage> {
    messages
        .into_iter()
        .map(|mut m| {
            m.content = budget_blocks(m.content);
            m
        })
        .collect()
}

/// 判断块列表是否含需要图像解码预算的 data URL 图片（顶层或工具结果内嵌）。
/// 无图像载荷时 [`budget_blocks`] 零解码（File / Video 占位为纯字符串替换），
/// 异步包装可直接同步执行，省去 spawn_blocking 的任务调度开销。
fn has_image_payload(blocks: &[InputContentBlock]) -> bool {
    blocks.iter().any(|b| match b {
        InputContentBlock::Image { image_url } => is_data_url(image_url),
        InputContentBlock::ToolResult(tr) => tr.images.iter().any(|u| is_data_url(u)),
        _ => false,
    })
}

/// [`budget_blocks`] 的异步版（P2）：图像解码/缩放/重编码为 CPU 密集操作
/// （常见 1~4MB 截图 <100ms，极端 20MB 上限图约数秒），经 `spawn_blocking`
/// 移出异步热路径，避免阻塞运行时 worker。无图像载荷时直接同步执行。
pub async fn budget_blocks_async(blocks: Vec<InputContentBlock>) -> Vec<InputContentBlock> {
    if !has_image_payload(&blocks) {
        return budget_blocks(blocks);
    }
    join_budget_task(move || budget_blocks(blocks)).await
}

/// [`budget_messages`] 的异步版：见 [`budget_blocks_async`]。
pub async fn budget_messages_async(messages: Vec<InputMessage>) -> Vec<InputMessage> {
    if !messages.iter().any(|m| has_image_payload(&m.content)) {
        return budget_messages(messages);
    }
    join_budget_task(move || budget_messages(messages)).await
}

/// [`budget_data_url_checked`] 的批量异步版：对工具结果媒体图片逐张预算，
/// 返回（预算后列表, 被剔除数）。见 [`budget_blocks_async`]。
pub async fn budget_media_urls_async(urls: Vec<String>) -> (Vec<String>, usize) {
    if !urls.iter().any(|u| is_data_url(u)) {
        return (urls, 0);
    }
    join_budget_task(move || {
        let mut kept = Vec::with_capacity(urls.len());
        let mut omitted = 0usize;
        for url in urls {
            match budget_data_url_checked(&url) {
                Ok(budgeted) => kept.push(budgeted),
                Err(_) => omitted += 1,
            }
        }
        (kept, omitted)
    })
    .await
}

/// 等待预算阻塞任务完成。预算函数为纯计算（无错误源），任务仅在预算逻辑
/// 自身 panic 时失败，此处原样传播 panic（与同步调用语义一致）。
async fn join_budget_task<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    match tokio::task::spawn_blocking(f).await {
        Ok(v) => v,
        Err(e) => panic!("image budget blocking task failed: {e}"),
    }
}

/// 去媒体降级（请求体超网关上限时的一次性重试视图）：请求视图中所有
/// data URL 媒体（Image / File / Video / 工具结果内嵌图片）替换为文本占位。
pub fn strip_all_media(messages: Vec<InputMessage>) -> Vec<InputMessage> {
    messages
        .into_iter()
        .map(|mut m| {
            m.content = m
                .content
                .into_iter()
                .map(|b| match b {
                    InputContentBlock::Image { image_url } if is_data_url(&image_url) => {
                        InputContentBlock::Text {
                            text: IMAGE_UNPROCESSABLE_PLACEHOLDER.to_string(),
                        }
                    }
                    InputContentBlock::Video { video_url } if is_data_url(&video_url) => {
                        InputContentBlock::Text {
                            text: "[video removed to fit request size limit]".to_string(),
                        }
                    }
                    InputContentBlock::File { name, file_data } if is_data_url(&file_data) => {
                        InputContentBlock::Text {
                            text: format!("[file '{name}' removed to fit request size limit]"),
                        }
                    }
                    InputContentBlock::ToolResult(mut tr) if !tr.images.is_empty() => {
                        let dropped = tr.images.len();
                        tr.images.clear();
                        tr.content
                            .push_str("\n[image removed to fit request size limit]");
                        tracing::debug!(dropped, "stripped tool-result images for oversized request");
                        InputContentBlock::ToolResult(tr)
                    }
                    other => other,
                })
                .collect();
            m
        })
        .collect()
}

/// 引用还原（ADR-016 D2）：请求视图把工具结果 images 中的本地路径引用读盘
/// 还原为 data URL，随后进入单图预算投影（[`budget_messages_async`]）。
///
/// 引用来源：截图等「图片块顶层直出」工具结果，经 `default_convert_to_llm`
/// 的 `flatten_media_json` 抽取 `local_path`。文件缺失/读取失败 → 引用剔除并
/// 在正文追加占位（失败降级而非请求失败）。公网 URL / data URL 原样放行。
pub fn resolve_file_image_refs(messages: Vec<InputMessage>) -> Vec<InputMessage> {
    messages
        .into_iter()
        .map(|mut m| {
            m.content = m
                .content
                .into_iter()
                .map(|b| match b {
                    InputContentBlock::ToolResult(mut tr) if !tr.images.is_empty() => {
                        let mut kept = Vec::with_capacity(tr.images.len());
                        let mut missing = 0usize;
                        for url in std::mem::take(&mut tr.images) {
                            if as_local_file(&url) {
                                match std::fs::read(&url) {
                                    Ok(bytes) => kept.push(format!(
                                        "data:{};base64,{}",
                                        sniff_image_mime(&bytes),
                                        base64::engine::general_purpose::STANDARD.encode(bytes)
                                    )),
                                    Err(_) => missing += 1,
                                }
                            } else {
                                kept.push(url);
                            }
                        }
                        if missing > 0 {
                            tr.content
                                .push_str(&format!("\n[{missing} screenshot file(s) no longer readable]"));
                        }
                        tr.images = kept;
                        InputContentBlock::ToolResult(tr)
                    }
                    other => other,
                })
                .collect();
            m
        })
        .collect()
}

/// [`resolve_file_image_refs`] 的异步版：读盘与 base64 编码为 IO/CPU 操作，
/// 经 `spawn_blocking` 移出异步热路径。无本地引用时直接同步执行。
pub async fn resolve_file_image_refs_async(messages: Vec<InputMessage>) -> Vec<InputMessage> {
    let has_refs = messages.iter().any(|m| {
        m.content.iter().any(|b| {
            matches!(b, InputContentBlock::ToolResult(tr) if tr.images.iter().any(|u| as_local_file(u)))
        })
    });
    if !has_refs {
        return resolve_file_image_refs(messages);
    }
    join_budget_task(move || resolve_file_image_refs(messages)).await
}

/// 判断请求视图图片 URL 是否为本地路径引用（非 data URL 且非公网 http(s) URL）。
fn as_local_file(url: &str) -> bool {
    !url.starts_with("data:") && !url.starts_with("http://") && !url.starts_with("https://")
}

/// 按魔数嗅探图片 MIME（引用还原用；截图均为 JPEG/PNG，WebP 兜底识别）。
fn sniff_image_mime(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG") {
        "image/png"
    } else if bytes.starts_with(b"RIFF") {
        "image/webp"
    } else {
        "image/jpeg"
    }
}

/// 判断是否为 data URL（`data:` 前缀；公网 URL / 路径引用为廉价载荷不参与淘汰）。
fn is_data_url(s: &str) -> bool {
    s.starts_with("data:")
}

/// 统计内容块中的重量媒体数（顶层 Image / data URL 形式的 File、Video /
/// ToolResult 内嵌图片），作为淘汰配额的计数单位。
fn count_heavy_blocks(blocks: &[InputContentBlock]) -> usize {
    blocks
        .iter()
        .map(|b| match b {
            InputContentBlock::Image { .. } => 1,
            InputContentBlock::Video { video_url } if is_data_url(video_url) => 1,
            InputContentBlock::File { file_data, .. } if is_data_url(file_data) => 1,
            InputContentBlock::ToolResult(tr) => tr.images.len(),
            _ => 0,
        })
        .sum()
}

/// 单图投影元信息（ADR-016 D4）：原始物理像素 → 请求视图像素。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageProjection {
    pub original: (u32, u32),
    pub view: (u32, u32),
}

/// 单图预算结果：请求视图 URL + 投影元信息（仅缩放发生时非 `None`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetedImage {
    pub url: String,
    pub projection: Option<ImageProjection>,
}

/// 对 data URL 图片执行上下文预算（含投影元信息，ADR-016 D3/D4）：超预算则
/// 降采样重编码（投影缓存命中直接复用上次重编码结果），并返回原始→视图
/// 尺寸投影；解码失败/损坏返回 `Err(占位文案)`（失败降级而非请求失败，由
/// 调用方把块替换为文本占位）；非 data URL（公网 URL）原样放行。
///
/// 同步 CPU 操作（解码/缩放/编码）。引擎热路径经 [`budget_blocks_async`] /
/// [`budget_media_urls_async`] 包裹到 `spawn_blocking`，避免阻塞异步运行时；
/// 单测与一次性入口可直接同步调用。
pub fn budget_data_url_detailed(url: &str) -> Result<BudgetedImage, &'static str> {
    let bytes = match parse_data_url_kind(url) {
        DataUrlParse::NotDataUrl => {
            return Ok(BudgetedImage {
                url: url.to_string(),
                projection: None,
            });
        }
        DataUrlParse::Invalid => return Err(IMAGE_UNPROCESSABLE_PLACEHOLDER),
        DataUrlParse::Valid { bytes } => bytes,
    };
    // 快路径：字节与像素（头部嗅探）均在预算内 → 原样通过，不解码。
    let within_pixels = header_pixel_count(&bytes).is_none_or(|px| px <= MAX_IMAGE_PIXELS);
    if bytes.len() <= MAX_IMAGE_BYTES && within_pixels {
        return Ok(BudgetedImage {
            url: url.to_string(),
            projection: None,
        });
    }
    // 超预算：解码 → 缩放/重编码；无法缩小时保留原图（总量护栏兜底）。
    let Some(decoded) = decode_with_metadata(&bytes) else {
        return Err(IMAGE_UNPROCESSABLE_PLACEHOLDER);
    };
    let scaled = scale_to_budget(&decoded.img);
    let (ow, oh) = decoded.img.dimensions();
    let (vw, vh) = scaled.dimensions();
    let projection = (vw != ow || vh != oh).then_some(ImageProjection {
        original: (ow, oh),
        view: (vw, vh),
    });
    // 投影缓存（ADR-016 D3）：同源字节 + 同目标参数 → 复用上次重编码结果。
    let cache_key = variant_cache_key(&bytes);
    if let Some(dir) = variant_cache_dir() {
        if let Some(hit) = read_variant_cache(&dir, &cache_key) {
            return Ok(BudgetedImage {
                url: hit,
                projection,
            });
        }
    }
    match encode_shrunk(&scaled, &decoded, bytes.len()) {
        Some((media_type, encoded)) => {
            if let Some(dir) = variant_cache_dir() {
                write_variant_cache(&dir, &cache_key, media_type, &encoded);
            }
            Ok(BudgetedImage {
                url: to_data_url(media_type, &encoded),
                projection,
            })
        }
        None => Ok(BudgetedImage {
            url: url.to_string(),
            projection: None,
        }),
    }
}

/// 对 data URL 图片执行上下文预算：超预算则降采样重编码；解码失败/损坏返回
/// `Err(占位文案)`（失败降级而非请求失败，由调用方把块替换为文本占位）；
/// 非 data URL（公网 URL / 路径引用）原样放行。需要投影元信息（坐标契约，
/// ADR-016 D4）时用 [`budget_data_url_detailed`]。
pub fn budget_data_url_checked(url: &str) -> Result<String, &'static str> {
    budget_data_url_detailed(url).map(|budgeted| budgeted.url)
}

/// 请求视图内老图淘汰：仅保留最近 [`MAX_CONTEXT_IMAGES`] 个重量媒体（按消息
/// 顺序），更早的替换为文本占位。state 原始消息不动，仅作用于发往
/// 模型的请求视图。
pub fn evict_old_images(messages: Vec<InputMessage>) -> Vec<InputMessage> {
    evict_old_media_with_quota(messages, MAX_CONTEXT_IMAGES)
}

/// 请求视图内重量媒体淘汰（图片数量 + File/Video data 块统一计数）：
/// 仅保留最近 `keep` 个重量媒体，更早的替换为文本占位。
fn evict_old_media_with_quota(messages: Vec<InputMessage>, keep: usize) -> Vec<InputMessage> {
    // 各消息携带的重量媒体数（顶层附件 + 工具结果内嵌）。
    let media_counts: Vec<usize> = messages
        .iter()
        .map(|m| count_heavy_blocks(&m.content))
        .collect();
    let total: usize = media_counts.iter().sum();
    if total <= keep {
        return messages;
    }

    // 顺序遍历：每条消息需淘汰数 = max(0, 该消息起剩余媒体数 - 保留配额)。
    let mut remaining = total;
    messages
        .into_iter()
        .zip(media_counts)
        .map(|(mut m, count)| {
            let evict_here = remaining.saturating_sub(keep);
            remaining = remaining.saturating_sub(count);
            if evict_here == 0 {
                return m;
            }
            let mut to_evict = evict_here;
            m.content = m
                .content
                .into_iter()
                .map(|block| match block {
                    InputContentBlock::Image { .. } if to_evict > 0 => {
                        to_evict -= 1;
                        InputContentBlock::Text {
                            text: EVICTED_IMAGE_PLACEHOLDER.into(),
                        }
                    }
                    InputContentBlock::Video { .. } if to_evict > 0 => {
                        to_evict -= 1;
                        InputContentBlock::Text {
                            text: EVICTED_VIDEO_PLACEHOLDER.into(),
                        }
                    }
                    InputContentBlock::File { name, file_data }
                        if to_evict > 0 && is_data_url(&file_data) =>
                    {
                        to_evict -= 1;
                        InputContentBlock::Text {
                            text: format!("[file '{name}' removed from earlier context to save tokens]"),
                        }
                    }
                    InputContentBlock::ToolResult(mut tr) if to_evict > 0 => {
                        let evict = to_evict.min(tr.images.len());
                        tr.images.drain(..evict);
                        to_evict -= evict;
                        if evict > 0 {
                            tr.content
                                .push_str("\n[image removed from earlier context to save tokens]");
                        }
                        InputContentBlock::ToolResult(tr)
                    }
                    other => other,
                })
                .collect();
            m
        })
        .collect()
}

/// 缩放到预算内：仅当超出长边 [`MAX_IMAGE_SIDE`] 时缩略（`thumbnail` 对小于
/// 目标框的图会按框上采样放大，必须显式跳过（等价于仅当宽或高超上限
/// 才缩放的守卫），
/// 仍超像素预算再按面积比例缩，缩放尺寸向下取整（floor 对齐）确保整数尺寸
/// 严格落在预算内。
fn scale_to_budget(img: &DynamicImage) -> DynamicImage {
    let (w0, h0) = img.dimensions();
    let scaled = if w0 > MAX_IMAGE_SIDE || h0 > MAX_IMAGE_SIDE {
        img.thumbnail(MAX_IMAGE_SIDE, MAX_IMAGE_SIDE)
    } else {
        img.clone()
    };
    let (w, h) = scaled.dimensions();
    let px = u64::from(w) * u64::from(h);
    if px <= MAX_IMAGE_PIXELS {
        return scaled;
    }
    // 面积比例缩放：target_scale = sqrt(MAX_IMAGE_PIXELS / px)，floor 保证不超。
    let ratio = ((MAX_IMAGE_PIXELS as f64) / (px as f64)).sqrt();
    let tw = (((w as f64) * ratio).floor() as u32).max(1);
    let th = (((h as f64) * ratio).floor() as u32).max(1);
    scaled.resize_exact(tw, th, image::imageops::FilterType::Triangle)
}

/// 解码结果：像素数据 + 需跨重编码携带的元数据（ICC / EXIF）。
struct DecodedImage {
    img: DynamicImage,
    icc_profile: Option<Vec<u8>>,
    exif: Option<Vec<u8>>,
}

/// 解码图片并抽取元数据（不应用方向变换，EXIF 随重编码输出保留，由查看端
/// 应用）。
///
/// ICC 仅保留 RGB 色彩空间 profile：JPEG 解码可能把 CMYK/YCCK 像素转为 RGB
/// 却带着源 profile，复制会错标输出（ICC 数据 16..20 字节为色彩空间签名）。
fn decode_with_metadata(bytes: &[u8]) -> Option<DecodedImage> {
    let mut decoder = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let icc_profile = decoder
        .icc_profile()
        .ok()
        .flatten()
        .filter(|profile| profile.get(16..20) == Some(b"RGB "));
    let exif = decoder.exif_metadata().ok().flatten();
    let img = DynamicImage::from_decoder(decoder).ok()?;
    Some(DecodedImage {
        img,
        icc_profile,
        exif,
    })
}

/// 重编码并尽量小于原字节（JPEG q85 输出约定）：
/// 含透明通道先走 PNG（保 ICC/EXIF），未缩小则拍平转 JPEG q85；
/// 两轮均未缩小时返回 `None`（调用方原样保留原图，交由反应式压缩兜底）。
/// 返回 `(media_type, 字节)`——字节供投影缓存落盘（ADR-016 D3）。
fn encode_shrunk(
    img: &DynamicImage,
    meta: &DecodedImage,
    original_len: usize,
) -> Option<(&'static str, Vec<u8>)> {
    if img.color().has_alpha() {
        let rgba = img.to_rgba8();
        let mut buf = Vec::new();
        let mut encoder = image::codecs::png::PngEncoder::new(&mut buf);
        let mut encoded_ok = apply_metadata(&mut encoder, meta).is_ok();
        if encoded_ok {
            encoded_ok = encoder
                .write_image(rgba.as_raw(), img.width(), img.height(), image::ColorType::Rgba8.into())
                .is_ok();
        }
        if encoded_ok && buf.len() < original_len {
            return Some(("image/png", buf));
        }
    }
    // JPEG q85（`encode_image` 自行处理 alpha 拍平）。
    let mut buf = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 85);
    apply_metadata(&mut encoder, meta).ok()?;
    encoder.encode_image(img).ok()?;
    (buf.len() < original_len).then_some(("image/jpeg", buf))
}

/// 把 ICC / EXIF 元数据写入编码器（编码器不支持时按错误上抛，由调用方降级）。
fn apply_metadata(
    encoder: &mut impl ImageEncoder,
    meta: &DecodedImage,
) -> Result<(), image::error::UnsupportedError> {
    if let Some(icc_profile) = &meta.icc_profile {
        encoder.set_icc_profile(icc_profile.clone())?;
    }
    if let Some(exif) = &meta.exif {
        encoder.set_exif_metadata(exif.clone())?;
    }
    Ok(())
}

/// 字节封装为 base64 data URL。
fn to_data_url(mime: &str, bytes: &[u8]) -> String {
    format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

/// 投影缓存目录（ADR-016 D3）：`<data_dir>/request-images/`，与 transcript /
/// memory 等落盘数据同根。目录解析失败时返回 `None`（缓存尽力而为，缺失
/// 不影响请求正确性，只是每次重编码）。
fn variant_cache_dir() -> Option<std::path::PathBuf> {
    Some(crate::transcript::data_dir().join("request-images"))
}

/// 投影缓存键：sha256(源字节 + 目标参数版本)。目标参数（长边/像素/字节
/// 上限/质量约定）任一变更时键自动失效，旧文件成孤儿（无害，可由 GC 清理），
/// 无需手工清缓存。
fn variant_cache_key(source_bytes: &[u8]) -> String {
    use sha2::Digest;
    let params = format!(
        "ava-harness/request-image-v1:side={MAX_IMAGE_SIDE};px={MAX_IMAGE_PIXELS};bytes={MAX_IMAGE_BYTES};q=85"
    );
    let mut hasher = sha2::Sha256::new();
    hasher.update(params.as_bytes());
    hasher.update(source_bytes);
    format!("{:x}", hasher.finalize())
}

/// 读投影缓存：`<key>.jpg` / `<key>.png` 命中则封装为 data URL。
fn read_variant_cache(dir: &std::path::Path, key: &str) -> Option<String> {
    let hit = [("image/jpeg", format!("{key}.jpg")), ("image/png", format!("{key}.png"))]
        .into_iter()
        .map(|(mime, name)| (mime, dir.join(name)))
        .find(|(_, path)| path.exists())?;
    let bytes = std::fs::read(hit.1).ok()?;
    Some(to_data_url(hit.0, &bytes))
}

/// 写投影缓存（tmp + rename 原子写；失败静默——缓存尽力而为，不阻塞请求）。
fn write_variant_cache(dir: &std::path::Path, key: &str, mime: &str, bytes: &[u8]) {
    let ext = if mime == "image/png" { "png" } else { "jpg" };
    let target = dir.join(format!("{key}.{ext}"));
    if target.exists() {
        return;
    }
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let tmp = dir.join(format!("{key}.{ext}.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, &target);
    } else {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// data URL 解析分类。
enum DataUrlParse {
    /// 非 data URL（公网 URL / 路径引用 / 非 base64 data URL）：原样放行。
    NotDataUrl,
    /// base64 载荷损坏：占位替换（不再原样透传坏图）。
    Invalid,
    /// 解析成功。
    Valid { bytes: Vec<u8> },
}

/// 解析 data URL；非 base64 data URL 视为非 data URL 载荷放行。
fn parse_data_url_kind(url: &str) -> DataUrlParse {
    let Some(rest) = url.strip_prefix("data:") else {
        return DataUrlParse::NotDataUrl;
    };
    let Some((_, payload)) = rest.split_once(";base64,") else {
        return DataUrlParse::NotDataUrl;
    };
    let payload = payload.trim();
    // 宽松解码：容忍 URL-safe 变体与空白字符（附件链路可能改写 base64）。
    match base64::engine::general_purpose::STANDARD
        .decode(payload)
        .or_else(|_| {
            let cleaned: String =
                payload.chars().filter(|c| !c.is_whitespace()).collect();
            let normalized = if cleaned.contains('+') || cleaned.contains('/') {
                cleaned
            } else {
                cleaned.replace('-', "+").replace('_', "/")
            };
            base64::engine::general_purpose::STANDARD.decode(normalized)
        }) {
        Ok(bytes) => DataUrlParse::Valid { bytes },
        Err(_) => DataUrlParse::Invalid,
    }
}

/// 估算 data URL base64 载荷解码后的字节数（不解码，payload 长度 ×3/4）；
/// 非 base64 data URL 返回 `None`。用于 File 大小预算的廉价预判。
fn data_url_bytes_estimate(url: &str) -> Option<usize> {
    let rest = url.strip_prefix("data:")?;
    let (_, payload) = rest.split_once(";base64,")?;
    Some(payload.trim().len() / 4 * 3)
}

/// 估算消息载荷总字节（data URL 取字符串长度 ≈ base64 体积；JSON 转义膨胀
/// 与工具 schema 的余量由 [`MAX_REQUEST_BODY_BYTES`] 的 25% 缓冲覆盖）。
fn estimate_messages_bytes(messages: &[InputMessage]) -> usize {
    messages
        .iter()
        .map(|m| {
            m.content
                .iter()
                .map(|b| match b {
                    InputContentBlock::Text { text } => text.len(),
                    InputContentBlock::Thinking { thinking } => thinking.len(),
                    InputContentBlock::Image { image_url } => image_url.len(),
                    InputContentBlock::Video { video_url } => video_url.len(),
                    InputContentBlock::File { name, file_data } => {
                        name.len() + file_data.len()
                    }
                    InputContentBlock::ToolUse { name, input, .. } => {
                        name.len() + input.to_string().len()
                    }
                    InputContentBlock::ToolResult(tr) => {
                        tr.content.len()
                            + tr.images.iter().map(std::string::String::len).sum::<usize>()
                    }
                })
                .sum::<usize>()
        })
        .sum()
}

/// 请求体总量护栏：估算消息载荷超过 [`MAX_REQUEST_BODY_BYTES`] 时渐进降载，
/// 每阶段后重估、达标即止：
///
/// 1. 收紧历史消息的重量媒体保留配额（[`MAX_CONTEXT_IMAGES`] → 4 → 2 → 0；
///    最后一条消息＝当前输入豁免，避免把用户刚附上的媒体淘汰掉）；
/// 2. 淘汰更早消息中的 File/Video data 块（保留最后一条消息的）；
/// 3. 由老到新裁剪大块工具结果文本（先截到 2000 字符，仍超再截到 500）。
pub fn enforce_request_body_budget(messages: Vec<InputMessage>) -> Vec<InputMessage> {
    if estimate_messages_bytes(&messages) <= MAX_REQUEST_BODY_BYTES {
        return messages;
    }
    let mut messages = messages;
    if messages.len() > 1 {
        for quota in [4usize, 2, 0] {
            let last = messages.len() - 1;
            let tail = messages.split_off(last);
            messages = evict_old_media_with_quota(messages, quota);
            messages.extend(tail);
            if estimate_messages_bytes(&messages) <= MAX_REQUEST_BODY_BYTES {
                return messages;
            }
        }
    }
    messages = strip_older_file_video_data(messages);
    if estimate_messages_bytes(&messages) <= MAX_REQUEST_BODY_BYTES {
        return messages;
    }
    truncate_tool_results(messages)
}

/// 淘汰更早消息中的 File/Video data 块（最后一条消息保留，通常是当前输入）。
fn strip_older_file_video_data(messages: Vec<InputMessage>) -> Vec<InputMessage> {
    let last = messages.len().saturating_sub(1);
    messages
        .into_iter()
        .enumerate()
        .map(|(idx, mut m)| {
            if idx >= last {
                return m;
            }
            m.content = m
                .content
                .into_iter()
                .map(|b| match b {
                    InputContentBlock::File { name, file_data } if is_data_url(&file_data) => {
                        InputContentBlock::Text {
                            text: format!("[file '{name}' removed to fit request size limit]"),
                        }
                    }
                    InputContentBlock::Video { video_url } if is_data_url(&video_url) => {
                        InputContentBlock::Text {
                            text: "[video removed to fit request size limit]".to_string(),
                        }
                    }
                    other => other,
                })
                .collect();
            m
        })
        .collect()
}

/// 由老到新裁剪大块工具结果文本（两档：2000 → 500 字符），达标即止。
fn truncate_tool_results(messages: Vec<InputMessage>) -> Vec<InputMessage> {
    const TRUNCATION_MARK: &str = "\n[...tool result truncated to fit request size limit]";
    let mut messages = messages;
    for keep in [2000usize, 500] {
        for idx in 0..messages.len() {
            for b in messages[idx].content.iter_mut() {
                match b {
                    InputContentBlock::ToolResult(tr) if tr.content.len() > keep => {
                        tr.content.truncate(keep);
                        tr.content.push_str(TRUNCATION_MARK);
                    }
                    _ => {}
                }
            }
            if estimate_messages_bytes(&messages) <= MAX_REQUEST_BODY_BYTES {
                return messages;
            }
        }
    }
    messages
}

/// 从图片头部嗅探像素总数（宽×高），无法识别返回 `None`。
///
/// 纯头部解析（不解码像素）：PNG IHDR / JPEG SOF / GIF / BMP / WebP。
fn header_pixel_count(bytes: &[u8]) -> Option<u64> {
    let (w, h) = header_dimensions(bytes)?;
    Some(u64::from(w) * u64::from(h))
}

/// 从图片头部嗅探 `(宽, 高)`，无法识别返回 `None`。
fn header_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() >= 24 && bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        // IHDR：宽高固定位于 16..24（BE u32）。
        let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
        let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
        return Some((w, h));
    }
    if bytes.len() >= 10 && bytes.starts_with(b"GIF8") {
        let w = u16::from_le_bytes(bytes[6..8].try_into().ok()?) as u32;
        let h = u16::from_le_bytes(bytes[8..10].try_into().ok()?) as u32;
        return Some((w, h));
    }
    if bytes.len() >= 26 && bytes.starts_with(b"BM") {
        let w = i32::from_le_bytes(bytes[18..22].try_into().ok()?).unsigned_abs();
        let h = i32::from_le_bytes(bytes[22..26].try_into().ok()?).unsigned_abs();
        return Some((w, h));
    }
    if bytes.len() >= 30 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return webp_dimensions(bytes);
    }
    if bytes.len() >= 10 && bytes.starts_with(&[0xFF, 0xD8]) {
        return jpeg_dimensions(bytes);
    }
    None
}

/// WebP 尺寸嗅探：VP8X（扩展头）从 canvas 字段取；VP8/VP8L 返回 `None`
/// （快路径仅用于预算预判，无法识别时仅走字节门槛，超限仍会完整解码）。
fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if &bytes[12..16] == b"VP8X" {
        // VP8X: 24..26 宽-1（24bit LE），27..29 高-1（24bit LE）。
        let read24 =
            |off: usize| u32::from(bytes[off]) | u32::from(bytes[off + 1]) << 8 | u32::from(bytes[off + 2]) << 16;
        return Some((read24(24) + 1, read24(27) + 1));
    }
    None
}

/// JPEG 尺寸嗅探：扫描 SOFn 段（0xC0..=0xCF，排除 C4/C8/CC）。
fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2usize;
    while i + 9 <= bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = bytes[i + 1];
        if marker == 0xFF {
            i += 1;
            continue;
        }
        let is_sof = (0xC0..=0xCF).contains(&marker) && ![0xC4, 0xC8, 0xCC].contains(&marker);
        if is_sof {
            let h = u16::from_be_bytes(bytes[i + 5..i + 7].try_into().ok()?) as u32;
            let w = u16::from_be_bytes(bytes[i + 7..i + 9].try_into().ok()?) as u32;
            return Some((w, h));
        }
        // 跳过段：段长 2 字节 BE（含自身两字节）。
        let len = usize::from(u16::from_be_bytes(bytes[i + 2..i + 4].try_into().ok()?));
        i += 2 + len;
    }
    None
}

#[cfg(test)]
#[path = "image_budget_tests.rs"]
mod tests;
