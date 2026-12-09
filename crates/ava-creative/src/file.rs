//! 文件辅助：本地文件 / URL 转 data URI。

use base64::Engine;

/// 将本地文件路径或 URL 解析为 data URI（供 DashScope 等接收 base64 的接口使用）。
///
/// - 若为存在的本地文件：读取并编码为 `data:<mime>;base64,...`。
/// - 若为 http(s) URL：原样返回。
/// - 若为 data URI：原样返回。
pub async fn get_file_data(file_path: &str) -> Result<String, String> {
    if file_path.starts_with("data:") {
        return Ok(file_path.to_string());
    }
    // 拒绝 file:// 协议，避免绕过本地路径限制读取任意文件。
    if file_path.starts_with("file://") {
        return Err("file:// URLs are not allowed".to_string());
    }
    let path = std::path::Path::new(file_path);
    if !path.exists() {
        if file_path.starts_with("http") {
            return Ok(file_path.to_string());
        }
        return Err(format!("Local file not found: {file_path}"));
    }
    let file_bytes = std::fs::read(path).map_err(|e| format!("Failed to read local file: {e}"))?;
    let base64_str = base64::engine::general_purpose::STANDARD.encode(file_bytes);
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png")
        .to_lowercase();
    let mime = match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        _ => "application/octet-stream",
    };
    Ok(format!("data:{mime};base64,{base64_str}"))
}
