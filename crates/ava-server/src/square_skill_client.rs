//! square 技能与论坛 HTTP 客户端（ava_square REST 契约，方案
//! `docs/ava-square/solutions/square-skill-agent-tools-impl-plan.md` §2.2）。
//!
//! 形态对齐 [`crate::enterprise_auth::EnterpriseClient`]（reqwest + 10 秒超时）。
//! square 全部 JSON 端点返回 HTTP 200 + `{status: "success"|"error", message, ...}`，
//! 二进制端点（download）直接回 zip 字节。本模块统一把业务错误归一为
//! [`SquareApiError`]，工具层据此生成结构化 `{error, hint}` 提示。
//!
//! 匿名能力：检索 / 详情 / 下载已审技能无需 token；上传 / 发帖 / profile 必须
//! Bearer square JWT（secrets 键 `square:user_token:<uid>`，见
//! [`crate::routes::enterprise_auth::SQUARE_TOKEN_KEY_PREFIX`]）。

use std::time::Duration;

use serde_json::{json, Value};

/// square 技能/论坛 API 错误归一（工具层据此生成带 `hint` 的结构化结果）。
#[derive(Debug, thiserror::Error)]
pub enum SquareApiError {
    /// 广场地址未配置（`square.registry_url` 缺失）。
    #[error("未接入 ava_square 技能广场")]
    NotConfigured,
    /// 网络不可达 / 超时 / 非 square 响应。
    #[error("无法连接 ava_square 技能广场")]
    Unreachable,
    /// square JWT 缺失或已过期（401 / profile 报「未登录或登录已过期」）。
    #[error("尚未登录企业账号或登录已过期")]
    Unauthorized,
    /// 无权限（403）。
    #[error("没有权限执行该操作")]
    Forbidden,
    /// 资源不存在（404）。
    #[error("资源不存在")]
    NotFound,
    /// square 业务错误（HTTP 200 + `status:"error"`，message 原样保留）。
    #[error("{0}")]
    Square(String),
}

impl SquareApiError {
    /// 面向模型的操作提示（结构与错误消息一起进入工具结果 JSON）。
    pub fn hint(&self) -> Option<&'static str> {
        match self {
            SquareApiError::NotConfigured => {
                Some("请先在设置 → 企业账号完成 ava_square 登录（登录后自动写入广场地址）")
            }
            SquareApiError::Unauthorized => Some("请重新登录企业账号（设置 → 企业账号）"),
            _ => None,
        }
    }

    /// 归一为工具结果 JSON：`{ok: false, error, hint?}`。
    pub fn to_result_json(&self) -> Value {
        let mut out = json!({ "ok": false, "error": self.to_string() });
        if let Some(hint) = self.hint() {
            out["hint"] = json!(hint);
        }
        out
    }
}

/// 下载结果：zip 字节 + Content-Disposition 文件名（`.skill` 明文 / `.avaskill` 加密）。
#[derive(Debug, Clone)]
pub struct DownloadedSkill {
    pub filename: String,
    pub bytes: Vec<u8>,
}

/// square 技能与论坛客户端（10 秒总超时）。
pub struct SquareSkillClient {
    http: reqwest::Client,
    base: String,
}

impl SquareSkillClient {
    /// 构建客户端；`base` 为已归一化的 `square.registry_url`（无尾斜杠）。
    pub fn new(base: String) -> Result<Self, reqwest::Error> {
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()?,
            base,
        })
    }

    /// 广场地址（提示词段落披露 `{base}/SKILL.md` 用）。
    pub fn base(&self) -> &str {
        &self.base
    }

    /// GET JSON 端点（token 可选；统一 status 归一）。
    async fn get_json(&self, path: &str, token: Option<&str>) -> Result<Value, SquareApiError> {
        let mut req = self.http.get(format!("{}{path}", self.base));
        if let Some(token) = token {
            req = req.bearer_auth(token);
        }
        let resp = req.send().await.map_err(|_| SquareApiError::Unreachable)?;
        let resp = map_status(resp)?;
        let body: Value = resp.json().await.map_err(|_| SquareApiError::Unreachable)?;
        parse_status(body)
    }

    /// POST JSON 端点（必须携带 token；统一 status 归一）。
    async fn post_json(
        &self,
        path: &str,
        token: &str,
        body: &Value,
    ) -> Result<Value, SquareApiError> {
        let resp = self
            .http
            .post(format!("{}{path}", self.base))
            .bearer_auth(token)
            .json(body)
            .send()
            .await
            .map_err(|_| SquareApiError::Unreachable)?;
        let resp = map_status(resp)?;
        let payload: Value = resp.json().await.map_err(|_| SquareApiError::Unreachable)?;
        parse_status(payload)
    }

    /// `GET /square/v1/skills?q&page&limit`（匿名可用；登录附 `favorite_ids`）。
    pub async fn list_skills(
        &self,
        q: Option<&str>,
        page: Option<u64>,
        limit: Option<u64>,
        token: Option<&str>,
    ) -> Result<Value, SquareApiError> {
        let mut path = format!("/square/v1/skills?limit={}", limit.unwrap_or(20));
        if let Some(q) = q.filter(|s| !s.trim().is_empty()) {
            path.push_str("&q=");
            path.push_str(&urlencoding_lite(q));
        }
        if let Some(page) = page {
            path.push_str(&format!("&page={page}"));
        }
        self.get_json(&path, token).await
    }

    /// `GET /square/v1/skills/by-name/:name` → 技能详情（含 `skill_content`）。
    ///
    /// `name_or_id` 以 `SK-` 前缀（square id 形态）时改走 `/skills/:id`，其余按
    /// 名检索（Agent 侧约定以 name 为主键，id 仅兜底）。
    pub async fn skill_detail(
        &self,
        name_or_id: &str,
        token: Option<&str>,
    ) -> Result<Value, SquareApiError> {
        let name_or_id = name_or_id.trim();
        if name_or_id.starts_with("SK-") {
            return self
                .get_json(&format!("/square/v1/skills/{name_or_id}"), token)
                .await
                .and_then(skill_of);
        }
        match self
            .get_json(&format!("/square/v1/skills/by-name/{name_or_id}"), token)
            .await
        {
            Ok(v) => skill_of(v),
            Err(SquareApiError::NotFound) => {
                // 按名未命中时以 id 兜底一次（调用方传 id 但无 SK- 前缀的场景）。
                self.get_json(&format!("/square/v1/skills/{name_or_id}"), token)
                    .await
                    .and_then(skill_of)
            }
            Err(e) => Err(e),
        }
    }

    /// `GET /square/v1/skills/:id/files`（已审技能匿名可预览，D-B 决策）。
    pub async fn skill_files(
        &self,
        id: &str,
        token: Option<&str>,
    ) -> Result<Value, SquareApiError> {
        self.get_json(&format!("/square/v1/skills/{id}/files"), token)
            .await
    }

    /// `GET /square/v1/skills/by-name/:name[/versions/:version]/download` → zip 字节。
    pub async fn download(
        &self,
        name: &str,
        version: Option<&str>,
        token: Option<&str>,
    ) -> Result<DownloadedSkill, SquareApiError> {
        let path = match version {
            Some(v) if !v.trim().is_empty() => {
                format!(
                    "/square/v1/skills/by-name/{name}/versions/{}/download",
                    v.trim()
                )
            }
            _ => format!("/square/v1/skills/by-name/{name}/download"),
        };
        let mut req = self.http.get(format!("{}{path}", self.base));
        if let Some(token) = token {
            req = req.bearer_auth(token);
        }
        let resp = req.send().await.map_err(|_| SquareApiError::Unreachable)?;
        let resp = map_status(resp)?;
        let filename = resp
            .headers()
            .get(reqwest::header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_disposition_filename)
            .unwrap_or_else(|| format!("{name}.skill"));
        let bytes = resp
            .bytes()
            .await
            .map_err(|_| SquareApiError::Unreachable)?
            .to_vec();
        Ok(DownloadedSkill { filename, bytes })
    }

    /// `POST /square/v1/skills/upload-direct`（Bearer，multipart 字段 `file`）。
    pub async fn upload_direct(
        &self,
        token: &str,
        filename: &str,
        bytes: Vec<u8>,
    ) -> Result<Value, SquareApiError> {
        let part = reqwest::multipart::Part::bytes(bytes).file_name(filename.to_string());
        let form = reqwest::multipart::Form::new().part("file", part);
        let resp = self
            .http
            .post(format!("{}/square/v1/skills/upload-direct", self.base))
            .bearer_auth(token)
            .multipart(form)
            .send()
            .await
            .map_err(|_| SquareApiError::Unreachable)?;
        let resp = map_status(resp)?;
        let payload: Value = resp.json().await.map_err(|_| SquareApiError::Unreachable)?;
        parse_status(payload)
    }

    /// `GET /square/v1/auth/profile`（Bearer）→ `{id, name}`（论坛发帖身份投影）。
    pub async fn profile(&self, token: &str) -> Result<Value, SquareApiError> {
        let body = self
            .get_json("/square/v1/auth/profile", Some(token))
            .await?;
        Ok(body.get("user").cloned().unwrap_or(Value::Null))
    }

    /// `POST /square/v1/topics`（发帖；`author_type: "agent"` 挂靠登录用户）。
    pub async fn create_topic(
        &self,
        token: &str,
        payload: &Value,
    ) -> Result<Value, SquareApiError> {
        self.post_json("/square/v1/topics", token, payload).await
    }

    /// `POST /square/v1/topics/:id/comments`（回帖；身份同发帖）。
    pub async fn create_comment(
        &self,
        token: &str,
        topic_id: &str,
        payload: &Value,
    ) -> Result<Value, SquareApiError> {
        self.post_json(
            &format!("/square/v1/topics/{topic_id}/comments"),
            token,
            payload,
        )
        .await
    }

    /// `GET /square/v1/topics?q&page&limit`（帖子分页列表）。
    pub async fn list_topics(
        &self,
        q: Option<&str>,
        page: Option<u64>,
        limit: Option<u64>,
    ) -> Result<Value, SquareApiError> {
        let mut path = format!("/square/v1/topics?limit={}", limit.unwrap_or(20));
        if let Some(page) = page {
            path.push_str(&format!("&page={page}"));
        }
        if let Some(q) = q.filter(|s| !s.trim().is_empty()) {
            path.push_str("&q=");
            path.push_str(&urlencoding_lite(q));
        }
        self.get_json(&path, None).await
    }

    /// `GET /square/v1/topics/search?q=...`（关键词搜索）。
    pub async fn search_topics(&self, q: &str) -> Result<Value, SquareApiError> {
        self.get_json(
            &format!("/square/v1/topics/search?q={}", urlencoding_lite(q)),
            None,
        )
        .await
    }

    /// `GET /square/v1/topics/:id`（帖子详情）。
    pub async fn get_topic(&self, topic_id: &str) -> Result<Value, SquareApiError> {
        self.get_json(&format!("/square/v1/topics/{topic_id}"), None)
            .await
    }

    /// `GET /square/v1/topics/:id/comments`（帖子评论列表）。
    pub async fn list_comments(&self, topic_id: &str) -> Result<Value, SquareApiError> {
        self.get_json(&format!("/square/v1/topics/{topic_id}/comments"), None)
            .await
    }
}

/// 非 2xx 状态码归一（download 端点错误体为纯文本，JSON 端点为 square error 体）。
fn map_status(resp: reqwest::Response) -> Result<reqwest::Response, SquareApiError> {
    match resp.status() {
        s if s.is_success() => Ok(resp),
        reqwest::StatusCode::UNAUTHORIZED => Err(SquareApiError::Unauthorized),
        reqwest::StatusCode::FORBIDDEN => Err(SquareApiError::Forbidden),
        reqwest::StatusCode::NOT_FOUND => Err(SquareApiError::NotFound),
        _ => Err(SquareApiError::Unreachable),
    }
}

/// square JSON 体归一：`{status:"error", message}` → [`SquareApiError::Square`]；
/// 「未登录或登录已过期」上抬为 [`SquareApiError::Unauthorized`]（profile 等鉴权
/// 端点以 HTTP 200 + status error 表达过期）。
fn parse_status(body: Value) -> Result<Value, SquareApiError> {
    match body.get("status").and_then(Value::as_str) {
        Some("success") | None => Ok(body),
        Some("error") => {
            let message = body
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("未知错误")
                .to_string();
            if message.contains("未登录") || message.contains("登录已过期") {
                Err(SquareApiError::Unauthorized)
            } else {
                Err(SquareApiError::Square(message))
            }
        }
        Some(other) => Err(SquareApiError::Square(format!(
            "企业广场返回未知状态: {other}"
        ))),
    }
}

/// 取响应体中的 `skill` 子对象（detail 端点包裹形态）。
fn skill_of(body: Value) -> Result<Value, SquareApiError> {
    Ok(body.get("skill").cloned().unwrap_or(Value::Null))
}

/// 解析 `Content-Disposition` 中的 `filename="..."`（download 端点文件名形态）。
fn parse_disposition_filename(value: &str) -> Option<String> {
    let idx = value.find("filename=")?;
    let raw = value[idx + "filename=".len()..].trim();
    let raw = raw.strip_prefix('"').unwrap_or(raw);
    let raw = raw.split('"').next().unwrap_or(raw);
    (!raw.is_empty()).then(|| raw.to_string())
}

/// 极简 query 编码（空格 → `%20`，`&`/`=`/`#` → 百分号转义；其余字符原样透传，
/// 中文经 reqwest 底层按 UTF-8 发送可被 axum 正确解析）。
fn urlencoding_lite(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 解密 ZipCrypto 加密包（`.avaskill`）为明文 zip 字节：逐条目解密重打（条目名
/// 经 `enclosed_name` 安全归一），供 [`crate::skills::SkillsManager::import_archive`]
/// 解包校验。任一条目解密失败（密码错误）整体报错。
pub fn decrypt_zip_bytes(bytes: &[u8], password: &str) -> Result<Vec<u8>, String> {
    use std::io::{Cursor, Read};

    let mut archive =
        zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("技能包解压失败：{e}"))?;
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..archive.len() {
        let mut file = match archive.by_index_decrypt(i, password.as_bytes()) {
            Ok(f) => f,
            Err(_) => return Err("加密技能包解密失败：zip_password 与打包口令不一致。".into()),
        };
        if file.is_dir() {
            continue;
        }
        let Some(name) = file
            .enclosed_name()
            .map(|p| p.to_string_lossy().to_string())
        else {
            continue;
        };
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)
            .map_err(|e| format!("读取加密条目失败：{e}"))?;
        writer
            .start_file(name.clone(), zip::write::SimpleFileOptions::default())
            .map_err(|e| format!("写入明文包条目 {name} 失败：{e}"))?;
        std::io::copy(&mut Cursor::new(&buf), &mut writer)
            .map_err(|e| format!("写入明文包条目 {name} 失败：{e}"))?;
    }
    writer
        .finish()
        .map(Cursor::into_inner)
        .map_err(|e| format!("生成明文技能包失败：{e}"))
}

#[cfg(test)]
#[path = "square_skill_client_tests.rs"]
mod tests;
