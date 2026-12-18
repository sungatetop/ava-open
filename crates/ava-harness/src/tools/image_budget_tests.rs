//! `image_budget` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use ava_providers::types::{InputContentBlock, Role, ToolResultContentBlock};
use image::{ImageBuffer, Rgba};

/// 生成不透明纯色测试图并编码为指定格式。
fn encode_test_image(w: u32, h: u32, format: image::ImageFormat) -> Vec<u8> {
    let mut img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::new(w, h);
    for (_, _, p) in img.enumerate_pixels_mut() {
        *p = Rgba([200, 60, 40, 255]);
    }
    let dynamic = DynamicImage::ImageRgba8(img);
    let mut buf = Vec::new();
    dynamic
        .write_to(&mut std::io::Cursor::new(&mut buf), format)
        .expect("encode test image");
    buf
}

fn data_url_of(mime: &str, bytes: &[u8]) -> String {
    format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

/// 测试用 data URL 解析（解码 base64 载荷，返回 (mime, 原始字节)）。
fn parse_test_data_url(url: &str) -> Option<(String, Vec<u8>)> {
    let rest = url.strip_prefix("data:")?;
    let (mime, payload) = rest.split_once(";base64,")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(payload.trim())
        .ok()?;
    Some((mime.to_string(), bytes))
}

#[test]
fn header_dims_png_jpeg_gif_bmp() {
    let png = encode_test_image(640, 480, image::ImageFormat::Png);
    assert_eq!(header_dimensions(&png), Some((640, 480)));

    let jpeg = encode_test_image(640, 480, image::ImageFormat::Jpeg);
    assert_eq!(header_dimensions(&jpeg), Some((640, 480)));

    let gif = encode_test_image(320, 200, image::ImageFormat::Gif);
    assert_eq!(header_dimensions(&gif), Some((320, 200)));

    let bmp = encode_test_image(100, 50, image::ImageFormat::Bmp);
    assert_eq!(header_dimensions(&bmp), Some((100, 50)));
}

#[test]
fn passthrough_small_image_untouched() {
    let png = encode_test_image(320, 240, image::ImageFormat::Png);
    let url = data_url_of("image/png", &png);
    assert_eq!(budget_data_url_checked(&url), Ok(url.clone()));
    assert_eq!(
        budget_blocks(vec![InputContentBlock::Image { image_url: url.clone() }]),
        vec![InputContentBlock::Image { image_url: url }]
    );
}

#[test]
fn downscales_oversized_png_within_budget() {
    // 2400×1600 = 3.84MP 超像素预算 → 缩至预算内并重编码。
    let png = encode_test_image(2400, 1600, image::ImageFormat::Png);
    let url = data_url_of("image/png", &png);
    let out = budget_data_url_checked(&url).expect("budgeted");
    assert_ne!(out, url, "oversized image must be rewritten");

    let (mime, bytes) = parse_test_data_url(&out).expect("parse budgeted url");
    let img = image::load_from_memory(&bytes).expect("decode budgeted image");
    let (w, h) = img.dimensions();
    assert!(u64::from(w) * u64::from(h) <= MAX_IMAGE_PIXELS, "pixels {w}x{h} exceed budget");
    assert!(w <= MAX_IMAGE_SIDE && h <= MAX_IMAGE_SIDE, "{w}x{h}");
    // Rgba8 源（含 alpha 通道）重编码走 PNG 分支。
    assert_eq!(mime, "image/png");
}

#[test]
fn reencodes_pixel_ok_but_oversized_bytes() {
    // 像素达标（800×600）但字节超 1MB：RGBA 噪声图制造不可压缩的大 PNG
    // （≈1.9MB），PNG 重编码不会变小 → 拍平转 JPEG q85；EXIF 随重编码保留。
    let mut img = ImageBuffer::<Rgba<u8>, Vec<u8>>::new(800, 600);
    for (idx, (_, _, p)) in img.enumerate_pixels_mut().enumerate() {
        let s = splitmix(idx as u64);
        *p = Rgba([s as u8, (s >> 8) as u8, (s >> 16) as u8, 255]);
    }
    let mut buf = Vec::new();
    let mut encoder = image::codecs::png::PngEncoder::new(&mut buf);
    encoder.set_exif_metadata(vec![0x11, 0x22, 0x33]).expect("set exif");
    encoder
        .write_image(img.as_raw(), 800, 600, image::ColorType::Rgba8.into())
        .expect("encode");
    assert!(buf.len() > MAX_IMAGE_BYTES, "test precondition: noisy rgba png > 1MB");

    let url = data_url_of("image/png", &buf);
    let out = budget_data_url_checked(&url).expect("budgeted");
    let (mime, bytes) = parse_test_data_url(&out).expect("parse");
    assert_eq!(mime, "image/jpeg", "unshrinkable png should flatten to jpeg");
    assert!(bytes.len() < buf.len(), "re-encode should shrink size");
    let decoded = image::load_from_memory(&bytes).expect("decode");
    assert_eq!(decoded.dimensions(), (800, 600), "pixels within budget: dims kept");
    // EXIF 元数据随重编码保留。
    let mut decoder = image::ImageReader::new(std::io::Cursor::new(&bytes))
        .with_guessed_format()
        .expect("guess format")
        .into_decoder()
        .expect("decoder");
    assert_eq!(decoder.exif_metadata().ok().flatten(), Some(vec![0x11, 0x22, 0x33]));
}

/// splitmix64：确定性伪噪声（测试专用）。
fn splitmix(x: u64) -> u64 {
    let mut s = x.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    s ^= s >> 30;
    s = s.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    s ^= s >> 27;
    s = s.wrapping_mul(0x94D0_49BB_1331_11EB);
    s ^= s >> 31;
    s
}

#[test]
fn invalid_or_corrupt_data_urls_degrade_to_placeholder() {
    // 损坏的 data URL：不再原样透传，降级为文本占位。
    assert_eq!(
        budget_data_url_checked("data:image/png;base64,###"),
        Err(IMAGE_UNPROCESSABLE_PLACEHOLDER)
    );
    let blocks = budget_blocks(vec![InputContentBlock::Image {
        image_url: "data:image/png;base64,###".into(),
    }]);
    assert!(matches!(&blocks[0], InputContentBlock::Text { text } if text.contains("[image omitted")));
    // 非 data URL（公网 URL / 路径 / 空）原样放行。
    assert_eq!(
        budget_data_url_checked("https://example.com/a.png"),
        Ok("https://example.com/a.png".to_string())
    );
    assert_eq!(budget_data_url_checked("not-a-data-url"), Ok("not-a-data-url".to_string()));
    assert_eq!(budget_data_url_checked(""), Ok(String::new()));
}

#[test]
fn file_over_budget_becomes_placeholder() {
    // 超过 MAX_FILE_BYTES 的 data URL 文件 → 文本占位（含文件名与走解析工具的提示）。
    let big = format!("data:application/pdf;base64,{}", "A".repeat(MAX_FILE_BYTES * 4 / 3 + 64));
    let blocks = budget_blocks(vec![InputContentBlock::File {
        name: "big.pdf".into(),
        file_data: big,
    }]);
    assert!(matches!(
        &blocks[0],
        InputContentBlock::Text { text } if text.contains("big.pdf") && text.contains("8 MB")
    ));
    // 预算内文件与路径引用原样保留。
    let small = InputContentBlock::File {
        name: "a.pdf".into(),
        file_data: "data:application/pdf;base64,AAAA".into(),
    };
    let path_ref = InputContentBlock::File {
        name: "b.pdf".into(),
        file_data: "C:/docs/b.pdf".into(),
    };
    assert_eq!(
        budget_blocks(vec![small, path_ref]),
        vec![
            InputContentBlock::File {
                name: "a.pdf".into(),
                file_data: "data:application/pdf;base64,AAAA".into(),
            },
            InputContentBlock::File {
                name: "b.pdf".into(),
                file_data: "C:/docs/b.pdf".into(),
            },
        ]
    );
}

#[test]
fn data_url_video_becomes_placeholder_public_url_kept() {
    let blocks = budget_blocks(vec![
        InputContentBlock::Video {
            video_url: "data:video/mp4;base64,AAAA".into(),
        },
        InputContentBlock::Video {
            video_url: "https://example.com/b.mp4".into(),
        },
    ]);
    assert!(matches!(&blocks[0], InputContentBlock::Text { text } if text.contains("[video omitted")));
    assert!(matches!(
        &blocks[1],
        InputContentBlock::Video { video_url } if video_url == "https://example.com/b.mp4"
    ));
}

#[test]
fn tool_result_rejected_image_dropped_with_note() {
    let tr = ToolResultContentBlock {
        tool_use_id: "t1".into(),
        content: "screenshot done".into(),
        images: vec!["data:image/png;base64,###".into()],
        is_error: false,
    };
    let out = budget_blocks(vec![InputContentBlock::ToolResult(tr)]);
    let InputContentBlock::ToolResult(tr) = &out[0] else {
        panic!("expected tool result block");
    };
    assert!(tr.images.is_empty(), "rejected image must be dropped");
    assert!(tr.content.contains("1 image(s) omitted"), "note appended: {}", tr.content);
}

#[test]
fn strip_all_media_replaces_data_urls_only() {
    let messages = vec![
        InputMessage {
            role: Role::User,
            content: vec![
                InputContentBlock::Image {
                    image_url: "data:image/png;base64,AAAA".into(),
                },
                InputContentBlock::Image {
                    image_url: "https://example.com/a.png".into(),
                },
                InputContentBlock::File {
                    name: "a.pdf".into(),
                    file_data: "data:application/pdf;base64,BBBB".into(),
                },
            ],
        },
        InputMessage {
            role: Role::Tool,
            content: vec![InputContentBlock::ToolResult(ToolResultContentBlock {
                tool_use_id: "t1".into(),
                content: "ok".into(),
                images: vec!["data:image/png;base64,CCCC".into()],
                is_error: false,
            })],
        },
    ];
    let out = strip_all_media(messages);
    let [first, second] = &out[..] else { panic!("two messages expected") };
    // data URL 图片 → 占位；公网 URL 保留。
    assert!(matches!(&first.content[0], InputContentBlock::Text { text } if text.contains("[image omitted")));
    assert!(matches!(&first.content[1], InputContentBlock::Image { .. }));
    // data URL 文件 → 占位（含文件名）。
    assert!(matches!(
        &first.content[2],
        InputContentBlock::Text { text } if text.contains("a.pdf")
    ));
    let InputContentBlock::ToolResult(tr) = &second.content[0] else {
        panic!("expected tool result");
    };
    assert!(tr.images.is_empty());
    assert!(tr.content.contains("[image removed to fit request size limit]"));
}

#[test]
fn total_body_budget_sheds_progressively() {
    let heavy_image = format!("data:image/png;base64,{}", "A".repeat(3 * 1024 * 1024));
    let heavy_file = format!("data:application/pdf;base64,{}", "B".repeat(9 * 1024 * 1024));
    let big_tool_text = "x".repeat(13 * 1024 * 1024);
    // 5 张 3MB 图（15MB）+ 9MB 文件 + 13MB 工具文本 → 逐阶段降载至预算内。
    let messages: Vec<InputMessage> = (0..5)
        .map(|_| InputMessage {
            role: Role::User,
            content: vec![InputContentBlock::Image {
                image_url: heavy_image.clone(),
            }],
        })
        .chain(std::iter::once(InputMessage {
            role: Role::User,
            content: vec![
                InputContentBlock::File {
                    name: "big.pdf".into(),
                    file_data: heavy_file,
                },
                InputContentBlock::ToolResult(ToolResultContentBlock {
                    tool_use_id: "t1".into(),
                    content: big_tool_text,
                    images: Vec::new(),
                    is_error: false,
                }),
            ],
        }))
        .collect();
    assert!(estimate_messages_bytes(&messages) > MAX_REQUEST_BODY_BYTES);

    let out = enforce_request_body_budget(messages);
    assert!(
        estimate_messages_bytes(&out) <= MAX_REQUEST_BODY_BYTES,
        "budget must converge below the request body limit"
    );
    // 最后一条消息（当前输入）的 File 豁免阶段 2，仅靠配额淘汰与文本裁剪收敛。
    let last = out.last().expect("non-empty");
    assert!(last.content.iter().any(|b| matches!(b, InputContentBlock::File { .. })));
    // 工具文本被裁剪并带标注。
    let InputContentBlock::ToolResult(tr) = last.content.last().expect("tool result") else {
        panic!("expected tool result block");
    };
    assert!(tr.content.len() < 13 * 1024 * 1024);
    assert!(tr.content.contains("truncated to fit request size limit"));
}

#[test]
fn total_body_budget_noop_below_limit() {
    let messages = vec![InputMessage {
        role: Role::User,
        content: vec![InputContentBlock::Text { text: "hello".into() }],
    }];
    let out = enforce_request_body_budget(messages.clone());
    assert_eq!(out, messages);
}

#[tokio::test]
async fn async_budget_offloads_and_matches_sync() {
    // 有图像载荷：走 spawn_blocking，行为与同步版一致（超像素预算 → 重写）。
    let png = encode_test_image(2400, 1600, image::ImageFormat::Png);
    let url = data_url_of("image/png", &png);
    let out = budget_blocks_async(vec![InputContentBlock::Image { image_url: url.clone() }]).await;
    assert!(
        matches!(&out[0], InputContentBlock::Image { image_url } if *image_url != url),
        "oversized image must be rewritten via async path"
    );

    // 无图像载荷：零解码快速路径，File 占位仍生效。
    let heavy_file = format!("data:application/pdf;base64,{}", "B".repeat(MAX_FILE_BYTES * 4 / 3 + 64));
    let out = budget_blocks_async(vec![InputContentBlock::File {
        name: "big.pdf".into(),
        file_data: heavy_file,
    }])
    .await;
    assert!(
        matches!(&out[0], InputContentBlock::Text { text } if text.contains("big.pdf")),
        "over-budget file must be replaced even on the sync fast path"
    );

    // 消息级异步版：与同步版等价。
    let messages = vec![InputMessage {
        role: Role::User,
        content: vec![InputContentBlock::Image { image_url: url.clone() }],
    }];
    let out = budget_messages_async(messages.clone()).await;
    assert_eq!(out.len(), 1);
    assert!(matches!(&out[0].content[0], InputContentBlock::Image { image_url } if *image_url != url));
}

#[tokio::test]
async fn async_media_urls_budget_and_count_omitted() {
    // 公网 URL 放行、损坏 data URL 计入剔除。
    let (kept, omitted) = budget_media_urls_async(vec![
        "https://example.com/a.png".to_string(),
        "data:image/png;base64,###".to_string(),
    ])
    .await;
    assert_eq!(kept, vec!["https://example.com/a.png".to_string()]);
    assert_eq!(omitted, 1);

    // 无 data URL：快速路径原样返回，零剔除。
    let urls = vec!["https://example.com/b.png".to_string()];
    let (kept, omitted) = budget_media_urls_async(urls.clone()).await;
    assert_eq!(kept, urls);
    assert_eq!(omitted, 0);
}

/// 统计消息列表中的图片总数（顶层附件 + 工具结果内嵌）。
fn count_images(msgs: &[InputMessage]) -> usize {
    msgs.iter()
        .map(|m| {
            m.content
                .iter()
                .filter(|b| matches!(b, InputContentBlock::Image { .. }))
                .count()
                + m.content
                    .iter()
                    .filter_map(|b| match b {
                        InputContentBlock::ToolResult(tr) => Some(tr.images.len()),
                        _ => None,
                    })
                    .sum::<usize>()
        })
        .sum()
}

#[test]
fn evict_keeps_recent_images_only() {
    let mk_user_image = |tag: &str| InputMessage {
        role: Role::User,
        content: vec![InputContentBlock::Image {
            image_url: format!("data:image/png;base64,{tag}"),
        }],
    };
    let mk_tool_result = |tag: &str, images: usize| InputMessage {
        role: Role::Tool,
        content: vec![InputContentBlock::ToolResult(ToolResultContentBlock {
            tool_use_id: format!("t{tag}"),
            content: format!("result {tag}"),
            images: (0..images)
                .map(|i| format!("data:image/png;base64,{tag}_{i}"))
                .collect(),
            is_error: false,
        })],
    };

    // 12 张图（8 附件 + t1 2 张 + t2 2 张），上限 8 → 最早的 4 张被淘汰。
    let messages = vec![
        mk_user_image("a1"),
        mk_user_image("a2"),
        mk_tool_result("t1", 2),
        mk_user_image("a3"),
        mk_user_image("a4"),
        mk_user_image("a5"),
        mk_user_image("a6"),
        mk_tool_result("t2", 2),
        mk_user_image("a7"),
        mk_user_image("a8"),
    ];
    let out = evict_old_images(messages);
    assert_eq!(count_images(&out), MAX_CONTEXT_IMAGES);
    // 最前面的附件被替换为文本占位。
    assert!(matches!(&out[0].content[0], InputContentBlock::Text { text } if text.contains("[image removed")));
    assert!(matches!(&out[1].content[0], InputContentBlock::Text { text } if text.contains("[image removed")));
    // 工具结果淘汰后保留文本并追加占位注记。
    let InputContentBlock::ToolResult(tr) = &out[2].content[0] else {
        panic!("expected tool result block");
    };
    assert!(tr.images.is_empty());
    assert!(tr.content.contains("[image removed"));
    // 保留侧：最近的图不受影响。
    assert_eq!(count_images(&out[8..]), 2);
}

#[test]
fn evict_noop_below_limit() {
    let messages = vec![InputMessage {
        role: Role::User,
        content: vec![InputContentBlock::Image {
            image_url: "data:image/png;base64,only".into(),
        }],
    }];
    let out = evict_old_images(messages);
    assert!(matches!(
        &out[0].content[0],
        InputContentBlock::Image { image_url } if image_url == "data:image/png;base64,only"
    ));
}

#[test]
fn budget_data_url_detailed_reports_projection() {
    // ADR-016 D4：超预算缩放发生时返回原始 → 视图尺寸投影，视图尺寸与
    // 重编码产物一致。
    let oversized = data_url_of("image/png", &encode_test_image(2000, 1500, image::ImageFormat::Png));
    let out = budget_data_url_detailed(&oversized).unwrap();
    let projection = out.projection.expect("超预算图应携带投影元信息");
    assert_eq!(projection.original, (2000, 1500));
    assert!(projection.view.0.max(projection.view.1) <= 1568);
    assert!(u64::from(projection.view.0) * u64::from(projection.view.1) <= MAX_IMAGE_PIXELS);
    let (_, bytes) = parse_test_data_url(&out.url).expect("应产出 data URL");
    let img = image::load_from_memory(&bytes).unwrap();
    assert_eq!(
        (img.width(), img.height()),
        (projection.view.0, projection.view.1)
    );
}

#[test]
fn budget_data_url_detailed_passthrough_no_projection() {
    let small = data_url_of("image/png", &encode_test_image(64, 32, image::ImageFormat::Png));
    let out = budget_data_url_detailed(&small).unwrap();
    assert_eq!(out.url, small);
    assert_eq!(out.projection, None);
}

#[test]
fn tool_result_scaled_image_appends_projection_note() {
    // ADR-016 D4：工具结果图片被缩放时正文追加坐标契约说明。
    let oversized = data_url_of("image/png", &encode_test_image(2000, 1500, image::ImageFormat::Png));
    let tr = ToolResultContentBlock {
        tool_use_id: "t1".into(),
        content: "screenshot saved".into(),
        images: vec![oversized],
        is_error: false,
    };
    let out = budget_blocks(vec![InputContentBlock::ToolResult(tr)]);
    let InputContentBlock::ToolResult(tr) = &out[0] else {
        panic!("expected tool result block");
    };
    assert!(
        tr.content.contains("image scaled to fit context"),
        "note appended: {}",
        tr.content
    );
    assert!(tr.content.contains("physical 2000x1500 px"), "note: {}", tr.content);
    assert!(tr.content.contains("tool coordinates are physical pixels"), "note: {}", tr.content);
    assert!(!tr.images.is_empty(), "缩放后的图片应保留");
}

#[test]
fn tool_result_projection_note_prefers_block_original_metadata() {
    // ADR-016 勘误：小窗截图 2x 视觉放大后源图 = 2 × 物理，注记 physical
    // 必须取块元数据 original_*（900x700）而非源图尺寸（1800x1400）。
    let upscaled = data_url_of("image/png", &encode_test_image(1800, 1400, image::ImageFormat::Png));
    let tr = ToolResultContentBlock {
        tool_use_id: "t1".into(),
        content: r#"{"type":"image","local_path":"C:/screens/s.jpg","width":1800,"height":1400,"original_width":900,"original_height":700}"#.into(),
        images: vec![upscaled],
        is_error: false,
    };
    let out = budget_blocks(vec![InputContentBlock::ToolResult(tr)]);
    let InputContentBlock::ToolResult(tr) = &out[0] else {
        panic!("expected tool result block");
    };
    assert!(tr.content.contains("image scaled to fit context"), "note: {}", tr.content);
    assert!(tr.content.contains("physical 900x700 px"), "note: {}", tr.content);
    assert!(!tr.content.contains("physical 1800x1400 px"), "note: {}", tr.content);
}

#[test]
fn tool_result_small_image_no_projection_note() {
    let small = data_url_of("image/png", &encode_test_image(64, 32, image::ImageFormat::Png));
    let tr = ToolResultContentBlock {
        tool_use_id: "t1".into(),
        content: "screenshot saved".into(),
        images: vec![small],
        is_error: false,
    };
    let out = budget_blocks(vec![InputContentBlock::ToolResult(tr)]);
    let InputContentBlock::ToolResult(tr) = &out[0] else {
        panic!("expected tool result block");
    };
    assert!(!tr.content.contains("image scaled"), "未缩放不应追加说明: {}", tr.content);
}

#[test]
fn variant_cache_key_is_stable_per_source_bytes() {
    let a = variant_cache_key(b"alpha");
    let b = variant_cache_key(b"alpha");
    let c = variant_cache_key(b"beta");
    assert_eq!(a, b, "同源字节键稳定");
    assert_ne!(a, c, "不同源字节键不同");
    assert_eq!(a.len(), 64, "sha256 hex 长度");
}

#[test]
fn variant_cache_write_read_roundtrip() {
    // ADR-016 D3：投影缓存读写（临时目录，测毕清理）。
    let dir = std::env::temp_dir().join(format!("ava_variant_cache_{}", std::process::id()));
    let key = variant_cache_key(b"roundtrip-source");
    write_variant_cache(&dir, &key, "image/jpeg", b"jpeg-bytes");
    let hit = read_variant_cache(&dir, &key).expect("缓存应命中");
    let (_, bytes) = parse_test_data_url(&hit).expect("命中产物应为 data URL");
    assert_eq!(bytes, b"jpeg-bytes");
    // PNG 媒体类型分支。
    let key_png = variant_cache_key(b"roundtrip-png");
    write_variant_cache(&dir, &key_png, "image/png", b"png-bytes");
    let hit_png = read_variant_cache(&dir, &key_png).expect("PNG 缓存应命中");
    assert!(hit_png.starts_with("data:image/png;base64,"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn resolve_file_image_refs_reads_local_files_to_data_urls() {
    // ADR-016 D2：引用还原——local_path 读盘转 data URL（magic bytes 嗅探 mime）。
    let dir = std::env::temp_dir().join(format!("ava_ref_resolve_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png_path = dir.join("shot.png");
    let bytes = encode_test_image(32, 16, image::ImageFormat::Png);
    std::fs::write(&png_path, &bytes).unwrap();
    let messages = vec![InputMessage {
        role: Role::Tool,
        content: vec![InputContentBlock::ToolResult(ToolResultContentBlock {
            tool_use_id: "t1".into(),
            content: "screenshot saved".into(),
            images: vec![
                png_path.to_string_lossy().to_string(),
                "https://example.com/a.png".into(),
                "data:image/png;base64,QUJD".into(),
            ],
            is_error: false,
        })],
    }];

    let out = resolve_file_image_refs(messages);
    let InputContentBlock::ToolResult(tr) = &out[0].content[0] else {
        panic!("expected tool result block");
    };
    assert_eq!(tr.images.len(), 3, "还原后数量不变");
    let (_, decoded) = parse_test_data_url(&tr.images[0]).expect("本地引用应还原为 data URL");
    assert_eq!(decoded, bytes);
    assert_eq!(tr.images[1], "https://example.com/a.png", "公网 URL 原样放行");
    assert_eq!(tr.images[2], "data:image/png;base64,QUJD", "data URL 原样放行");
    assert_eq!(tr.content, "screenshot saved");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn resolve_file_image_refs_missing_file_degrades_with_note() {
    let messages = vec![InputMessage {
        role: Role::Tool,
        content: vec![InputContentBlock::ToolResult(ToolResultContentBlock {
            tool_use_id: "t1".into(),
            content: "screenshot saved".into(),
            images: vec![
                std::env::temp_dir()
                    .join(format!("ava_missing_{}.jpg", std::process::id()))
                    .to_string_lossy()
                    .to_string(),
            ],
            is_error: false,
        })],
    }];

    let out = resolve_file_image_refs(messages);
    let InputContentBlock::ToolResult(tr) = &out[0].content[0] else {
        panic!("expected tool result block");
    };
    assert!(tr.images.is_empty(), "缺失文件引用应剔除");
    assert!(
        tr.content.contains("1 screenshot file(s) no longer readable"),
        "占位注记: {}",
        tr.content
    );
}
