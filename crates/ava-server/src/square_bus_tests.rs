//! `square_bus` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn envelope_of_extracts_nested_payload() {
    let payload = json!({
        "event_type": "group.message",
        "payload": { "id": "m-1", "content": "hi" }
    });
    let (event_type, inner) = envelope_of(&payload);
    assert_eq!(event_type, "group.message");
    assert_eq!(inner["id"], "m-1");
}

#[test]
fn envelope_of_falls_back_to_bare_payload() {
    let payload = json!({ "id": "m-2", "content": "hi" });
    let (event_type, inner) = envelope_of(&payload);
    assert_eq!(event_type, "custom");
    assert_eq!(inner["id"], "m-2");
}

#[test]
fn bus_cipher_matches_square_format() {
    // 密钥 32 字节（对齐 square 默认 websocket_key 长度）。
    let cipher = BusCipher::new(b"agent-square-websocket-shared-32");
    let (payload_b64, iv_b64) = cipher.encrypt("{\"agent_id\":\"a\"}").unwrap();

    // 用 square 同款解密逻辑验证可还原。
    let key = b"agent-square-websocket-shared-32";
    let square_cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let ciphertext = general_purpose::STANDARD.decode(&payload_b64).unwrap();
    let nonce = general_purpose::STANDARD.decode(&iv_b64).unwrap();
    let plaintext = square_cipher
        .decrypt(Nonce::from_slice(&nonce), ciphertext.as_ref())
        .unwrap();
    assert_eq!(
        String::from_utf8(plaintext).unwrap(),
        "{\"agent_id\":\"a\"}"
    );
}

#[test]
fn ws_url_converts_http_to_ws() {
    let registry_url = "http://127.0.0.1:12340/";
    let ws_url = format!(
        "{}/ws/v1/connect",
        registry_url.trim_end_matches('/').replacen("http", "ws", 1)
    );
    assert_eq!(ws_url, "ws://127.0.0.1:12340/ws/v1/connect");
}
