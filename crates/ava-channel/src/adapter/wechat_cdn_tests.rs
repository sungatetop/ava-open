//! `wechat_cdn` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use ecb::cipher::{BlockEncryptMut, generic_array::GenericArray};
use serde_json::json;

#[test]
fn decode_aes_key_base64_of_raw_16b() {
    let key = [7u8; 16];
    assert_eq!(decode_aes_key(&BASE64.encode(key)), Some(key));
}

#[test]
fn decode_aes_key_base64_of_32_hex() {
    let hex = "00112233445566778899aabbccddeeff";
    let encoded = BASE64.encode(hex.as_bytes());
    assert_eq!(decode_aes_key(&encoded), hex_decode_16(hex));
}

#[test]
fn decode_aes_key_raw_hex() {
    let hex = "00112233445566778899aabbccddeeff";
    assert_eq!(decode_aes_key(hex), hex_decode_16(hex));
}

#[test]
fn decode_aes_key_rejects_invalid() {
    assert_eq!(decode_aes_key(""), None);
    assert_eq!(decode_aes_key("not-base64!!"), None);
    assert_eq!(decode_aes_key("00112233445566778899aabbccddee"), None);
    assert_eq!(decode_aes_key("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"), None);
}

#[test]
fn aes_ecb_roundtrip() {
    let key = [0x42u8; 16];
    let plain = b"hello wechat media payload".to_vec();
    let cipher = ecb::Encryptor::<aes::Aes128>::new(GenericArray::from_slice(&key))
        .encrypt_padded_vec_mut::<Pkcs7>(&plain);
    assert_eq!(decrypt_aes_ecb(&cipher, &key), Some(plain));
}

#[test]
fn aes_ecb_rejects_bad_lengths() {
    let key = [1u8; 16];
    assert_eq!(decrypt_aes_ecb(&[], &key), None);
    assert_eq!(decrypt_aes_ecb(&[0u8; 15], &key), None);
}

#[test]
fn media_mime_ext_image_sniffs() {
    let png = [0x89, b'P', b'N', b'G'];
    assert_eq!(
        media_mime_ext("image", &png, None),
        ("image/png".to_string(), "png".to_string())
    );
    assert_eq!(
        media_mime_ext("image", b"xx", None),
        ("image/jpeg".to_string(), "jpeg".to_string())
    );
}

#[test]
fn media_mime_ext_file_and_video() {
    assert_eq!(
        media_mime_ext("video", &[], None),
        ("video/mp4".to_string(), "mp4".to_string())
    );
    assert_eq!(
        media_mime_ext("file", &[], Some("report.pdf")),
        ("application/pdf".to_string(), "pdf".to_string())
    );
}

#[test]
fn known_size_over_limit_reads_len_string() {
    let item = json!({ "file_item": { "len": "26214401" } });
    assert!(known_size_over_limit(&item, "file_item"));
    let item = json!({ "file_item": { "len": "1024" } });
    assert!(!known_size_over_limit(&item, "file_item"));
    let item = json!({ "file_item": {} });
    assert!(!known_size_over_limit(&item, "file_item"));
}

#[test]
fn expected_md5_reads_file_and_video_fields() {
    let item = json!({ "file_item": { "md5": "ABC" } });
    assert_eq!(expected_md5(&item, "file_item"), Some("ABC"));
    let item = json!({ "video_item": { "video_md5": "def" } });
    assert_eq!(expected_md5(&item, "video_item"), Some("def"));
    let item = json!({ "image_item": { "media": {} } });
    assert_eq!(expected_md5(&item, "image_item"), None);
}
