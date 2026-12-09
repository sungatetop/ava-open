//! 微信 CDN 媒体下载与解密（AES-128-ECB + PKCS7）。
//!
//! 协议事实（逆向结论，见 `docs/ava-server/modules/channels/channel-media-support-design.md` §1.3）：
//! - 入站 item 携带 `media: { encrypt_query_param, aes_key, encrypt_type, full_url }`；
//! - 下载 = 裸 GET `{cdn}/download?encrypted_query_param=<eqp>`（`full_url` 存在时优先），
//!   无需鉴权头，响应体即密文；
//! - `aes_key` 有三种编码形态：base64(裸 16B) / base64(32 位 hex) / 裸 32 位 hex，
//!   按形态探测解码；
//! - md5 校验（`file_item.md5` / `video_md5`），不匹配仅告警不拒收。

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use ecb::cipher::{BlockDecryptMut, KeyInit, block_padding::Pkcs7};
use serde_json::Value;
use sha2::{Digest, Sha256};
use md5::Md5;

/// 微信 C2C 媒体 CDN 基址。
const CDN_BASE: &str = "https://novac2c.cdn.weixin.qq.com/c2c";
/// 单媒体大小上限：25MB（自限，超限降级为占位文本）。
pub(crate) const MAX_MEDIA_BYTES: usize = 25 * 1024 * 1024;
/// 下载超时。
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30);

/// 媒体下载失败原因：入站降级文案据此区分「过大未下载」与一般失败。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MediaDownloadError {
    /// 媒体超过大小上限（已知尺寸预检或响应体超限）。
    TooLarge,
    /// 其余失败（网络 / 解密 / 落盘）。
    Failed,
}

/// 下载并解密一条微信 CDN 媒体，落盘后返回 `(路径, mime)`。
///
/// `media` 为入站 item 的 `media` 对象；`kind` ∈ image/voice/file/video，决定 mime
/// 推断；`expect_md5` 不匹配仅告警。失败返回 [`MediaDownloadError`]，由调用方
/// 按类别降级占位文本，不阻断消息流程。
pub(crate) async fn download_wechat_media(
    http: &reqwest::Client,
    media: &Value,
    kind: &str,
    file_name: Option<&str>,
    expect_md5: Option<&str>,
) -> Result<(PathBuf, String), MediaDownloadError> {
    let aes_key = media["aes_key"].as_str().unwrap_or("");
    let key = decode_aes_key(aes_key).ok_or(MediaDownloadError::Failed)?;
    let url = match media["full_url"].as_str().filter(|s| !s.is_empty()) {
        Some(full) => full.to_string(),
        None => {
            let eqp = media["encrypt_query_param"].as_str().unwrap_or("");
            if eqp.is_empty() {
                return Err(MediaDownloadError::Failed);
            }
            format!("{CDN_BASE}/download?encrypted_query_param={eqp}")
        }
    };
    let ciphertext = http
        .get(&url)
        .timeout(DOWNLOAD_TIMEOUT)
        .send()
        .await
        .map_err(|e| {
            tracing::debug!(%e, kind, "wechat media download: request failed");
            MediaDownloadError::Failed
        })?
        .bytes()
        .await
        .map_err(|e| {
            tracing::debug!(%e, kind, "wechat media download: fetch failed");
            MediaDownloadError::Failed
        })?;
    if ciphertext.is_empty() || ciphertext.len() > MAX_MEDIA_BYTES {
        tracing::debug!(size = ciphertext.len(), kind, "wechat media download: size rejected");
        return Err(MediaDownloadError::TooLarge);
    }
    let plain = decrypt_aes_ecb(&ciphertext, &key).ok_or(MediaDownloadError::Failed)?;
    if let Some(expect) = expect_md5.filter(|s| !s.is_empty()) {
        let actual = hex_lower(&Md5::digest(&plain));
        if !actual.eq_ignore_ascii_case(expect) {
            tracing::warn!(kind, expect, actual, "wechat media md5 mismatch (accepting)");
        }
    }
    let (mime, ext) = media_mime_ext(kind, &plain, file_name);
    // 落盘名以 encrypt_query_param（媒体唯一标识）sha256 前 16 hex 命名，幂等复用。
    let eqp = media["encrypt_query_param"].as_str().filter(|s| !s.is_empty()).unwrap_or(&url);
    let mut hasher = Sha256::new();
    hasher.update(eqp.as_bytes());
    let digest = hex_lower(&hasher.finalize());
    let dir = std::env::temp_dir().join("ava_channel_media");
    let path = dir.join(format!("wx_{}.{ext}", &digest[..16]));
    if !path.exists() {
        std::fs::create_dir_all(&dir).map_err(|e| {
            tracing::debug!(%e, "wechat media download: mkdir failed");
            MediaDownloadError::Failed
        })?;
        std::fs::write(&path, &plain).map_err(|e| {
            tracing::debug!(%e, "wechat media download: write failed");
            MediaDownloadError::Failed
        })?;
    }
    tracing::debug!(kind, size = plain.len(), %mime, "wechat media downloaded");
    Ok((path, mime))
}

/// aes_key 三形态探测解码：裸 32 位 hex / base64(裸 16B) / base64(32 位 hex)。
pub(crate) fn decode_aes_key(key: &str) -> Option<[u8; 16]> {
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    // 形态 3：裸 32 位 hex。
    if key.len() == 32 && key.chars().all(|c| c.is_ascii_hexdigit()) {
        return hex_decode_16(key);
    }
    let decoded = BASE64.decode(key).ok()?;
    match decoded.len() {
        // 形态 1：base64(裸 16B)。
        16 => Some(decoded.try_into().ok()?),
        // 形态 2：base64(32 位 hex) → 再 hex 解码。
        32 => hex_decode_16(std::str::from_utf8(&decoded).ok()?),
        _ => None,
    }
}

/// AES-128-ECB + PKCS7 解密（密文长度须为 16 的非零倍数）。
fn decrypt_aes_ecb(ciphertext: &[u8], key: &[u8; 16]) -> Option<Vec<u8>> {
    use ecb::cipher::generic_array::GenericArray;
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(16) {
        return None;
    }
    ecb::Decryptor::<aes::Aes128>::new(GenericArray::from_slice(key))
        .decrypt_padded_vec_mut::<Pkcs7>(ciphertext)
        .ok()
}

/// 32 位 hex → 16 字节；非法输入返回 `None`。
fn hex_decode_16(s: &str) -> Option<[u8; 16]> {
    if s.len() != 32 || !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// 按媒体类别推断 `(mime, ext)`：图片魔数嗅探（兜底 jpeg）、视频恒 mp4、
/// 文件/语音按文件名扩展名。
fn media_mime_ext(kind: &str, plain: &[u8], file_name: Option<&str>) -> (String, String) {
    match kind {
        "video" => ("video/mp4".to_string(), "mp4".to_string()),
        "file" | "voice" => super::file_mime_ext(file_name.unwrap_or("file.bin")),
        // image（缺省）
        _ => {
            let mime = super::sniff_image_mime(plain).unwrap_or("image/jpeg");
            let ext = mime.strip_prefix("image/").unwrap_or("jpeg");
            (mime.to_string(), ext.to_string())
        }
    }
}

/// item 已知明文尺寸（`{kind}_item.len` 字符串）是否超限（超限跳过下载）。
pub(crate) fn known_size_over_limit(item: &Value, kind_field: &str) -> bool {
    item[kind_field]["len"]
        .as_str()
        .and_then(|s| s.parse::<u64>().ok())
        .is_some_and(|n| n > MAX_MEDIA_BYTES as u64)
}

/// 期望 md5：取 `{kind}_item.md5` / `{kind}_item.video_md5`（缺失返回 `None`）。
pub(crate) fn expected_md5<'a>(item: &'a Value, kind_field: &str) -> Option<&'a str> {
    item[kind_field]["md5"]
        .as_str()
        .or_else(|| item[kind_field]["video_md5"].as_str())
        .filter(|s| !s.is_empty())
}

/// 字节序列小写 hex 编码。
fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

#[cfg(test)]
#[path = "wechat_cdn_tests.rs"]
mod tests;
