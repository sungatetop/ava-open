//! `view_image` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use std::path::PathBuf;
use std::sync::Arc;

/// 测试执行辅助：返回 details（Err 映射回 message，保持旧断言语义）。
async fn run(arguments: Value) -> Result<Value, String> {
    let tool = ViewImageTool::new();
    let call = ToolCall { id: "t".into(), name: tool.definition().name, arguments };
    tool.execute(&call, &CancellationToken::new(), Arc::new(|_| {}))
        .await
        .map(|r| r.details)
        .map_err(|f| f.message)
}

/// 8 字节 PNG 签名 + IHDR 头部，足以通过 magic bytes 校验。
const PNG_BYTES: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
    b'R',
];

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ava_view_image_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn sniff_recognizes_supported_formats() {
    assert_eq!(sniff_image_mime(PNG_BYTES), Some("image/png"));
    assert_eq!(sniff_image_mime(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
    assert_eq!(sniff_image_mime(b"GIF89a...."), Some("image/gif"));
    assert_eq!(sniff_image_mime(b"GIF87a...."), Some("image/gif"));
    assert_eq!(sniff_image_mime(b"BM\x36\x00\x00\x00"), Some("image/bmp"));
    assert_eq!(
        sniff_image_mime(b"RIFF\x24\x00\x00\x00WEBPVP8 "),
        Some("image/webp")
    );
}

#[test]
fn sniff_rejects_non_image_bytes() {
    assert_eq!(sniff_image_mime(b"plain text"), None);
    assert_eq!(sniff_image_mime(b"RIFFnotwebp"), None);
    assert_eq!(sniff_image_mime(&[0xFF, 0xD8]), None);
    assert_eq!(sniff_image_mime(&[]), None);
}

#[test]
fn read_rejects_text_file_with_fake_png_extension() {
    let dir = TempDir::new("fake_png");
    let path = dir.path("fake.png");
    std::fs::write(&path, b"not an image at all").expect("write fake image");

    let err = read_image_capped(&path, MAX_VIEW_IMAGE_BYTES).unwrap_err();
    assert!(err.contains("不是受支持的图片格式"), "{err}");
}

#[test]
fn read_rejects_missing_file_and_directory() {
    let dir = TempDir::new("missing");
    let missing = dir.path("nope.png");
    let err = read_image_capped(&missing, MAX_VIEW_IMAGE_BYTES).unwrap_err();
    assert!(err.contains("无法读取图片"), "{err}");

    let err = read_image_capped(&dir.0, MAX_VIEW_IMAGE_BYTES).unwrap_err();
    assert!(err.contains("是目录"), "{err}");
}

#[test]
fn read_rejects_oversized_file() {
    let dir = TempDir::new("oversize");
    let path = dir.path("big.png");
    // 仅写 PNG 签名 + 填充到超上限（稀疏写避免 20MB 全量随机填充开销）。
    let mut bytes = PNG_BYTES.to_vec();
    bytes.resize(MAX_VIEW_IMAGE_BYTES + 1, 0);
    std::fs::write(&path, &bytes).expect("write big file");

    let err = read_image_capped(&path, MAX_VIEW_IMAGE_BYTES).unwrap_err();
    assert!(err.contains("图片过大"), "{err}");
}

#[test]
fn read_accepts_real_image_within_limit() {
    let dir = TempDir::new("ok");
    let path = dir.path("ok.png");
    std::fs::write(&path, PNG_BYTES).expect("write png");

    let (mime, bytes) = read_image_capped(&path, MAX_VIEW_IMAGE_BYTES).expect("read ok");
    assert_eq!(mime, "image/png");
    assert_eq!(bytes, PNG_BYTES);
}

#[tokio::test]
async fn execute_returns_standard_image_block() {
    let dir = TempDir::new("exec");
    let path = dir.path("shot.png");
    std::fs::write(&path, PNG_BYTES).expect("write png");

    let result = run(json!({ "path": path.to_string_lossy() }))
        .await
        .expect("execute ok");

    assert_eq!(result["type"], "image");
    assert_eq!(result["source"]["type"], "base64");
    assert_eq!(result["source"]["media_type"], "image/png");
    let data = result["source"]["data"].as_str().expect("data present");
    assert_eq!(
        data,
        base64::engine::general_purpose::STANDARD.encode(PNG_BYTES)
    );
}

#[tokio::test]
async fn execute_requires_path_argument() {
    let err = run(json!({})).await.unwrap_err();
    assert_eq!(err, "ViewImage: missing path");
}

#[test]
fn definition_and_metadata() {
    let tool = ViewImageTool::new();
    assert_eq!(tool.definition().name, "ViewImage");
    assert_eq!(tool.metadata().risk_level, "low");
    assert_eq!(tool.metadata().category, "vision");
    assert!(tool.metadata().parallel_safe());
}
