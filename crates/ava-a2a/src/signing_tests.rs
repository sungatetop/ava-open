//! signing 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use serde_json::{json, Value};

use super::{
    b64url_decode, b64url_encode, canonical_jcs, card_signature_status,
    payload_b64_without_signatures, CardSignatureStatus, CardSigner, SigningError,
    SIGNING_KEY_FILE,
};
use crate::AgentCard;
use std::path::PathBuf;

/// 临时密钥目录（进程级隔离，测试结束清理）。
fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_a2a_signing_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// 测试卡片（含非 ASCII 描述，覆盖转义路径）。
fn sample_card() -> AgentCard {
    AgentCard::builder()
        .name("实例甲".to_string())
        .description("中文描述 with spaces".to_string())
        .url("http://127.0.0.1:8765".to_string())
        .version("1.0.0".to_string())
        .capabilities(serde_json::from_value(json!({ "streaming": true })).unwrap())
        .skills(vec![crate::AgentSkill::new(
            "pdf-export".to_string(),
            "PDF Export".to_string(),
            "导出 PDF".to_string(),
            vec!["docs".to_string()],
        )])
        .build()
}

/// JCS：对象键字典序递归排序（含嵌套）、数组保序、中文原样不转义、控制字符
/// ECMAScript 短转义。
#[test]
fn canonical_jcs_sorts_keys_and_escapes_strings() {
    let value = json!({
        "zeta": 1,
        "alpha": { "b": [3, 1, 2], "a": true },
        "middle": null,
        "cn": "中文\"引号\"\n换行"
    });
    let text = String::from_utf8(canonical_jcs(&value).unwrap()).unwrap();
    assert_eq!(
        text,
        "{\"alpha\":{\"a\":true,\"b\":[3,1,2]},\"cn\":\"中文\\\"引号\\\"\\n换行\",\"middle\":null,\"zeta\":1}"
    );
}

/// 键排序按 UTF-16 码元（RFC 8785）：U+10000（代理对 [0xD800,0xDC00]）排在
/// U+FFFD（单码元 [0xFFFD]）之前，与码点/UTF-8 字节序相反。
#[test]
fn canonical_jcs_orders_keys_by_utf16_code_units() {
    let value = json!({ "\u{FFFD}": 1, "\u{10000}": 2, "a": 3 });
    let text = String::from_utf8(canonical_jcs(&value).unwrap()).unwrap();
    let expected = format!("{{\"a\":3,\"{}\":2,\"{}\":1}}", '\u{10000}', '\u{FFFD}');
    assert_eq!(text, expected);
}

/// 浮点数字拒绝（受约束 JCS 局限）。
#[test]
fn canonical_jcs_rejects_float_numbers() {
    assert!(matches!(
        canonical_jcs(&json!({ "x": 1.5 })),
        Err(SigningError::UnsupportedFloat)
    ));
}

/// base64url 往返 + RFC 4648 向量（无填充、URL 安全字母表）。
#[test]
fn b64url_roundtrip_matches_vectors() {
    assert_eq!(b64url_encode(b"f"), "Zg");
    assert_eq!(b64url_encode(b"foo"), "Zm9v");
    assert_eq!(b64url_encode(&[251, 255, 190]), "-_--");
    assert_eq!(b64url_decode("-_--").unwrap(), vec![251, 255, 190]);
    assert!(b64url_decode("Zm9v!").is_err());
}

/// 签名→验签通过（三态 verified）；protected header 自包含 jwk + kid；
/// 密钥落盘且重载后签名一致（重签幂等：剥离旧签名后载荷不变）。
#[test]
fn sign_card_roundtrip_verifies_with_embedded_jwk() {
    let dir = temp_dir("roundtrip");
    let key_path = dir.join(SIGNING_KEY_FILE);
    let signer = CardSigner::load_or_generate(&key_path, "inst-123").unwrap();

    let signed = signer.sign_card(&sample_card());
    assert_eq!(signed.signatures.len(), 1);
    let card_value = serde_json::to_value(&signed).unwrap();
    assert_eq!(card_signature_status(&card_value), CardSignatureStatus::Verified);

    let protected = card_value["signatures"][0]["protected"].as_str().unwrap();
    let header: Value = serde_json::from_slice(&b64url_decode(protected).unwrap()).unwrap();
    assert_eq!(header["alg"], "EdDSA");
    assert_eq!(header["kid"], "inst-123");
    assert_eq!(header["jwk"]["kty"], "OKP");
    assert_eq!(header["jwk"]["crv"], "Ed25519");
    assert_eq!(header["jwk"]["x"].as_str().unwrap().len(), 43);

    // 密钥落盘 + 重载同钥 → 签名一致；重签幂等。
    assert!(key_path.exists());
    let reloaded = CardSigner::load_or_generate(&key_path, "inst-123").unwrap();
    let resigned = reloaded.sign_card(&signed);
    assert_eq!(resigned.signatures, signed.signatures);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 验签载荷剥离 signatures：与签名输入一致，解码后确无 signatures 键。
#[test]
fn payload_b64_excludes_signatures_field() {
    let dir = temp_dir("payload");
    let signer = CardSigner::load_or_generate(&dir.join(SIGNING_KEY_FILE), "kid-2").unwrap();
    let signed = signer.sign_card(&sample_card());
    let value = serde_json::to_value(&signed).unwrap();
    let unsigned_value = {
        let mut v = value.clone();
        if let Some(obj) = v.as_object_mut() {
            obj.remove("signatures");
        }
        v
    };
    assert_eq!(
        payload_b64_without_signatures(&value).unwrap(),
        payload_b64_without_signatures(&unsigned_value).unwrap()
    );
    let decoded = String::from_utf8(
        b64url_decode(&payload_b64_without_signatures(&value).unwrap()).unwrap(),
    )
    .unwrap();
    assert!(!decoded.contains("signatures"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 篡改任一字节（签名段 / 载荷段）→ invalid；无签名 → none；结构损坏 →
/// invalid。注：翻转签名首字符——尾字符低 4 位为 base64 填充位，可能不改变
/// 解码字节。
#[test]
fn tampered_signature_or_payload_fails_verification() {
    let dir = temp_dir("tamper");
    let signer = CardSigner::load_or_generate(&dir.join(SIGNING_KEY_FILE), "inst-abcd").unwrap();
    let signed = signer.sign_card(&sample_card());

    let mut value = serde_json::to_value(&signed).unwrap();
    let sig = value["signatures"][0]["signature"].as_str().unwrap().to_string();
    let mut flipped = sig.clone();
    let replacement = if sig.starts_with('A') { "B" } else { "A" };
    flipped.replace_range(0..1, replacement);
    value["signatures"][0]["signature"] = json!(flipped);
    assert_eq!(card_signature_status(&value), CardSignatureStatus::Invalid);

    let mut tampered_payload = serde_json::to_value(&signed).unwrap();
    tampered_payload["name"] = json!("实例乙");
    assert_eq!(
        card_signature_status(&tampered_payload),
        CardSignatureStatus::Invalid
    );

    assert_eq!(
        card_signature_status(&serde_json::to_value(sample_card()).unwrap()),
        CardSignatureStatus::Unsigned
    );
    assert_eq!(
        card_signature_status(&json!({ "signatures": [] })),
        CardSignatureStatus::Unsigned
    );
    assert_eq!(
        card_signature_status(&json!({ "signatures": [{ "signature": "AAAA" }] })),
        CardSignatureStatus::Invalid
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// —— 阶段 6 P2 补充：webhook JWT 签发 + JWKS 公钥分发 ——

/// 解 JWT 单段 base64url → JSON 值。
fn jwt_segment(jwt: &str, index: usize) -> Value {
    let segment = jwt.split('.').nth(index).unwrap();
    serde_json::from_slice(&b64url_decode(segment).unwrap()).unwrap()
}

/// sign_jwt：3 段式结构、header alg/kid/typ、claims 原样承载。
#[test]
fn sign_jwt_produces_compact_three_segment_token() {
    let dir = std::env::temp_dir().join(format!("ava_a2a_jwt_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let signer = CardSigner::load_or_generate(&dir.join(SIGNING_KEY_FILE), "inst-ab12").unwrap();

    let claims = json!({
        "iss": "11111111-2222-3333-4444-555555555555",
        "aud": "http://127.0.0.1:9/hook",
        "iat": 1_800_000_000_i64,
        "exp": 1_800_000_300_i64,
        "taskId": "task-1",
    });
    let jwt = signer.sign_jwt(&claims).unwrap();

    assert_eq!(jwt.split('.').count(), 3, "JWT 应为 3 段 compact");
    let header = jwt_segment(&jwt, 0);
    assert_eq!(header["alg"], "EdDSA");
    assert_eq!(header["kid"], "inst-ab12");
    assert_eq!(header["typ"], "JWT");
    // claims 逐字段回读（JCS 规范化仅影响序列化形态，不影响语义）。
    let payload = jwt_segment(&jwt, 1);
    assert_eq!(payload, claims);
    assert_eq!(signer.kid(), "inst-ab12");

    let _ = std::fs::remove_dir_all(&dir);
}

/// JWKS 验签回环：从 `jwks()` 取 `keys[0].x` 重建公钥，验证 JWT 签名段。
#[test]
fn jwks_public_key_verifies_jwt_signature() {
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};

    let dir = std::env::temp_dir().join(format!("ava_a2a_jwks_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let signer = CardSigner::load_or_generate(&dir.join(SIGNING_KEY_FILE), "inst-jw99").unwrap();

    let claims = json!({ "iss": "inst", "aud": "http://127.0.0.1:9/hook", "iat": 1, "exp": 2 });
    let jwt = signer.sign_jwt(&claims).unwrap();

    let jwks = signer.jwks();
    let key = &jwks["keys"][0];
    assert_eq!(key["kty"], "OKP");
    assert_eq!(key["crv"], "Ed25519");
    assert_eq!(key["use"], "sig");
    assert_eq!(key["alg"], "EdDSA");
    assert_eq!(key["kid"], "inst-jw99");

    let mut segments = jwt.split('.');
    let signing_input =
        format!("{}.{}", segments.next().unwrap(), segments.next().unwrap());
    let sig_b64 = segments.next().unwrap();
    let pubkey = VerifyingKey::from_bytes(
        &b64url_decode(key["x"].as_str().unwrap())
            .unwrap()[..]
            .try_into()
            .unwrap(),
    )
    .unwrap();
    let signature = Signature::from_slice(&b64url_decode(sig_b64).unwrap()).unwrap();
    pubkey
        .verify(signing_input.as_bytes(), &signature)
        .expect("JWKS 公钥应能验证 JWT 签名");

    let _ = std::fs::remove_dir_all(&dir);
}
