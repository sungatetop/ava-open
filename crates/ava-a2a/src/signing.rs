//! AgentCard 卡签名（阶段 6 P1）：RFC 8785 受约束 JCS + Ed25519 JWS（EdDSA）。
//!
//! 信任模型（TOFU）：JWS protected header 内嵌 `jwk` 公钥（self-signed），
//! `kid` = 实例 id 前 8 字符（调用方截取）。注册中心验签仅三态标注，不拒绝
//! 注册；后续演进公钥钉扎/证书链时规范化与 JWS 结构不变。密钥 seed hex 落盘
//! `data_dir/a2a_signing_key`（POSIX 0600；Windows 无 0600 等效位权限模型，
//! 依赖用户目录 ACL）。规范化局限：仅整数数字（浮点拒绝——卡片字段集无浮点，
//! 出现即签发失败而非静默错签）；键排序按 UTF-16 码元（RFC 8785 §3.2.3）。

use std::fmt;
use std::path::Path;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde_json::Value;

/// 私钥文件名（相对 data_dir）。
pub const SIGNING_KEY_FILE: &str = "a2a_signing_key";

/// 签名/验签错误。
#[derive(Debug)]
pub enum SigningError {
    /// JSON 序列化失败。
    Json(serde_json::Error),
    /// 受约束 JCS 不支持的输入（浮点数字）。
    UnsupportedFloat,
    /// base64url 解码失败。
    Base64,
    /// JWS 结构不合法（header 缺字段 / alg 不符 / 长度不对）。
    Malformed,
    /// Ed25519 密钥/签名操作失败。
    Crypto(ed25519_dalek::ed25519::Error),
    /// 密钥文件 IO 失败。
    Io(std::io::Error),
    /// 密钥文件内容不合法（非 64 位 hex）。
    KeyFile,
}

impl fmt::Display for SigningError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(e) => write!(f, "json: {e}"),
            Self::UnsupportedFloat => write!(f, "受约束 JCS 不支持浮点数字"),
            Self::Base64 => write!(f, "base64url 解码失败"),
            Self::Malformed => write!(f, "JWS 结构不合法"),
            Self::Crypto(e) => write!(f, "ed25519: {e}"),
            Self::Io(e) => write!(f, "key io: {e}"),
            Self::KeyFile => write!(f, "密钥文件应为 64 位 hex（32 字节 seed）"),
        }
    }
}

/// 卡片签名验签三态（TOFU 标注，不拒绝注册）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardSignatureStatus {
    /// 无签名（旧实例 / 未启用签名）。
    Unsigned,
    /// 全部签名验签通过。
    Verified,
    /// 任一签名验签失败。
    Invalid,
}

impl CardSignatureStatus {
    /// JSON 标注值（注册面/发现面透出）。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Unsigned => "none",
            Self::Verified => "verified",
            Self::Invalid => "invalid",
        }
    }
}

const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// base64url 编码（RFC 4648 §5，无填充）。
fn b64url_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | chunk.get(1).map_or(0, |b| u32::from(*b)) << 8
            | chunk.get(2).map_or(0, |b| u32::from(*b));
        out.push(B64URL[(n >> 18) as usize & 63] as char);
        out.push(B64URL[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(B64URL[(n >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(B64URL[n as usize & 63] as char);
        }
    }
    out
}

/// base64url 解码（无填充）。
fn b64url_decode(s: &str) -> Result<Vec<u8>, SigningError> {
    let mut acc: u32 = 0;
    let mut bits = 0_u32;
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    for c in s.chars() {
        let v = match c {
            'A'..='Z' => c as u32 - 'A' as u32,
            'a'..='z' => c as u32 - 'a' as u32 + 26,
            '0'..='9' => c as u32 - '0' as u32 + 52,
            '-' => 62,
            '_' => 63,
            '=' | '\n' | '\r' | ' ' | '\t' => continue,
            _ => return Err(SigningError::Base64),
        };
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

/// JSON 值 → RFC 8785 规范化字节（受约束实现，语义见模块文档）。
pub fn canonical_jcs(value: &Value) -> Result<Vec<u8>, SigningError> {
    let mut out = String::new();
    write_jcs(value, &mut out)?;
    Ok(out.into_bytes())
}

fn write_jcs(value: &Value, out: &mut String) -> Result<(), SigningError> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                out.push_str(&i.to_string());
            } else if let Some(u) = n.as_u64() {
                out.push_str(&u.to_string());
            } else {
                return Err(SigningError::UnsupportedFloat);
            }
        }
        // serde_json 字符串转义与 ECMAScript JSON.stringify 一致（短转义 +
        // \u00xx 小写），非 ASCII 原样 UTF-8。
        Value::String(s) => {
            out.push_str(&serde_json::to_string(s).map_err(SigningError::Json)?);
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_jcs(item, out)?;
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
            out.push('{');
            for (i, (key, val)) in entries.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).map_err(SigningError::Json)?);
                out.push(':');
                write_jcs(val, out)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

/// 卡片签发器：持有 Ed25519 私钥与 kid。
#[derive(Clone)]
pub struct CardSigner {
    signing_key: SigningKey,
    kid: String,
}

impl CardSigner {
    /// 加载或生成密钥（`path` 处 hex 64 字符 = 32 字节 seed；POSIX 0600）。
    pub fn load_or_generate(path: &Path, kid: impl Into<String>) -> Result<Self, SigningError> {
        let seed: [u8; 32] = match std::fs::read_to_string(path) {
            Ok(hex) => decode_seed_hex(hex.trim())?,
            Err(_) => {
                let key = SigningKey::generate(&mut rand::rngs::OsRng);
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(SigningError::Io)?;
                }
                std::fs::write(path, hex_encode(&key.to_bytes())).map_err(SigningError::Io)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
                }
                key.to_bytes()
            }
        };
        Ok(Self {
            signing_key: SigningKey::from_bytes(&seed),
            kid: kid.into(),
        })
    }

    /// 对卡片签发并附加 `signatures`：先剥离既有 `signatures`，对剥离后的
    /// 卡片做 JCS 规范化，签名 `protected.payload`；`protected` 头自包含
    /// `jwk` 公钥。规范化/序列化失败时返回原卡（fail-open，不签名）。
    pub fn sign_card(&self, card: &crate::AgentCard) -> crate::AgentCard {
        let mut signed = card.clone();
        let Ok(mut value) = serde_json::to_value(card) else {
            return signed;
        };
        if let Some(obj) = value.as_object_mut() {
            obj.remove("signatures");
        }
        let protected = b64url_encode(self.protected_header_json().as_bytes());
        let payload_b64 = match canonical_jcs(&value) {
            Ok(bytes) => b64url_encode(&bytes),
            Err(_) => return signed,
        };
        let signing_input = format!("{protected}.{payload_b64}");
        let sig = self.signing_key.sign(signing_input.as_bytes());
        signed.signatures = vec![crate::AgentCardSignature::new(
            protected,
            b64url_encode(&sig.to_bytes()),
            None,
        )];
        signed
    }

    /// 实例签名密钥 id（kid）。
    pub fn kid(&self) -> &str {
        &self.kid
    }

    /// 公钥 JWK（`{kty: OKP, crv: Ed25519, x}`，x 为 base64url 公钥）。
    pub fn public_jwk(&self) -> Value {
        let x = b64url_encode(&self.signing_key.verifying_key().to_bytes());
        serde_json::json!({ "kty": "OKP", "crv": "Ed25519", "x": x })
    }

    /// JWK Set（JWKS，`/.well-known/jwks.json` 响应体）：公钥带
    /// `use: sig` / `alg: EdDSA` / `kid`（与卡签名、webhook JWT 同一密钥对）。
    pub fn jwks(&self) -> Value {
        let mut jwk = self.public_jwk();
        if let Some(obj) = jwk.as_object_mut() {
            obj.insert("use".to_string(), Value::String("sig".to_string()));
            obj.insert("alg".to_string(), Value::String("EdDSA".to_string()));
            obj.insert("kid".to_string(), Value::String(self.kid.clone()));
        }
        serde_json::json!({ "keys": [jwk] })
    }

    /// 签发 webhook JWT（3 段式 compact：`b64url(header).b64url(claims).b64url(sig)`）。
    ///
    /// header `{"alg":"EdDSA","kid":…,"typ":"JWT"}`（公钥经 JWKS 端点分发，
    /// 不内嵌 jwk）；claims 由调用方构造（iss/aud/iat/exp/taskId），以受约束
    /// JCS 规范化后签名——与卡签名同一 Ed25519 密钥对。claims 含浮点时
    /// 返回 [`SigningError::UnsupportedFloat`]（不静默错签）。
    pub fn sign_jwt(&self, claims: &Value) -> Result<String, SigningError> {
        let header = canonical_jcs(&serde_json::json!({
            "alg": "EdDSA",
            "kid": self.kid,
            "typ": "JWT",
        }))?;
        let payload = canonical_jcs(claims)?;
        let signing_input = format!(
            "{}.{}",
            b64url_encode(&header),
            b64url_encode(&payload)
        );
        let sig = self.signing_key.sign(signing_input.as_bytes());
        Ok(format!(
            "{}.{}",
            signing_input,
            b64url_encode(&sig.to_bytes())
        ))
    }

    /// protected header JSON（规范化）：alg / kid / 内嵌 jwk 公钥。
    fn protected_header_json(&self) -> String {
        let x = b64url_encode(&self.signing_key.verifying_key().to_bytes());
        let header = serde_json::json!({
            "alg": "EdDSA",
            "kid": self.kid,
            "jwk": { "kty": "OKP", "crv": "Ed25519", "x": x }
        });
        match canonical_jcs(&header) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(_) => header.to_string(),
        }
    }
}

/// 卡片签名三态判定：`signatures` 缺失/空 → Unsigned；全部验签通过 →
/// Verified；任一失败 → Invalid。签名输入为剥离 `signatures` 的规范化字节。
pub fn card_signature_status(card_value: &Value) -> CardSignatureStatus {
    let Some(Value::Array(sigs)) = card_value.get("signatures") else {
        return CardSignatureStatus::Unsigned;
    };
    if sigs.is_empty() {
        return CardSignatureStatus::Unsigned;
    }
    let payload = match payload_b64_without_signatures(card_value) {
        Ok(p) => p,
        Err(_) => return CardSignatureStatus::Invalid,
    };
    if sigs.iter().all(|sig| verify_signature_entry(&payload, sig).is_ok()) {
        CardSignatureStatus::Verified
    } else {
        CardSignatureStatus::Invalid
    }
}

/// 剥离 `signatures` 后载荷的 base64url（签名输入第二段）。
fn payload_b64_without_signatures(value: &Value) -> Result<String, SigningError> {
    let mut stripped = value.clone();
    if let Some(obj) = stripped.as_object_mut() {
        obj.remove("signatures");
    }
    Ok(b64url_encode(&canonical_jcs(&stripped)?))
}

/// 验证单条 JWS 签名条目（`{"protected": ..., "signature": ...}`）。
fn verify_signature_entry(payload_b64: &str, entry: &Value) -> Result<(), SigningError> {
    let protected = entry
        .get("protected")
        .and_then(Value::as_str)
        .ok_or(SigningError::Malformed)?;
    let sig_b64 = entry
        .get("signature")
        .and_then(Value::as_str)
        .ok_or(SigningError::Malformed)?;

    let header: Value =
        serde_json::from_slice(&b64url_decode(protected)?).map_err(SigningError::Json)?;
    if header.get("alg").and_then(Value::as_str) != Some("EdDSA") {
        return Err(SigningError::Malformed);
    }
    let x = header
        .get("jwk")
        .and_then(|jwk| jwk.get("x"))
        .and_then(Value::as_str)
        .ok_or(SigningError::Malformed)?;
    let pubkey_bytes = b64url_decode(x)?;
    let pubkey = VerifyingKey::from_bytes(
        pubkey_bytes.as_slice().try_into().map_err(|_| SigningError::Malformed)?,
    )
    .map_err(SigningError::Crypto)?;

    let sig = Signature::from_slice(&b64url_decode(sig_b64)?).map_err(SigningError::Crypto)?;
    let signing_input = format!("{protected}.{payload_b64}");
    pubkey
        .verify_strict(signing_input.as_bytes(), &sig)
        .map_err(SigningError::Crypto)
}

/// 32 字节 seed → 64 字符小写 hex。
fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// hex（64 字符）→ 32 字节 seed。
fn decode_seed_hex(hex: &str) -> Result<[u8; 32], SigningError> {
    if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(SigningError::KeyFile);
    }
    let mut seed = [0_u8; 32];
    for (i, byte) in seed.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).map_err(|_| SigningError::KeyFile)?;
    }
    Ok(seed)
}

#[cfg(test)]
#[path = "signing_tests.rs"]
mod tests;
