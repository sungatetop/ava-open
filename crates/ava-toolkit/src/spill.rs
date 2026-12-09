//! 工具结果 spill 文件服务：把被留存机制省略的完整文本落盘，供模型恢复读取。
//!
//! 对齐 dsh `@deepseek-ai/dsh-spill` 词汇：[`SpillLocator`] 是面向模型的不透明
//! 句柄（本地后端即文件路径；消费方经 [`SpillRef::retrieval_hint`] 渲染，绝不
//! 解析）；[`SpillOwner`] 以会话 id 归组存储；[`SpillSource`] 是描述性来源
//! （绝非访问控制）。
//!
//! 与 [`crate::jobs::spill`]（jobs settle 观测转存）是两个关注点：本模块服务
//! **模型可见的恢复路径**——落盘文件会拼进省略通知交还模型；jobs 转存是
//! 观测增强，仅经 `JobView::log_file` 暴露。
//!
//! 根目录由装配方注入（对齐 jobs 先例：toolkit 不依赖任何数据目录模块），
//! 文件生命周期 = 会话生命周期（[`SpillService::remove_owner`] 连带删除）。
//! 落盘失败静默降级（warn + `None`）：spill 是恢复增强，非正确性依赖，失败时
//! 调用方回填原样内容即可。

use std::fs;
use std::path::PathBuf;

use crate::jobs::SessionId;
use crate::retention::{Omitted, RetentionUnit, describe_omitted};

/// 面向模型的不透明句柄：一个已落盘 artifact。本地后端即文件路径字符串。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpillLocator(String);

impl SpillLocator {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// spill 的落盘归属命名空间（会话 id 归组；fork 出的会话继承 seed 中已有
/// locator，不复制不换主，fork 后产生的 spill 归子会话）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpillOwner {
    pub session_id: SessionId,
}

/// spill 产物的生产者。工具结果携带模型签发的 call id；会话引用标识被捕获
/// 的源会话。仅作描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpillSource {
    Tool {
        tool_name: String,
        call_id: String,
        /// artifact 简短人类标签（如 `result`）。
        label: String,
    },
    SessionReference {
        session_id: String,
        label: String,
    },
}

/// 一次文本落盘请求。
#[derive(Debug, Clone)]
pub struct SaveTextSpill {
    pub owner: SpillOwner,
    pub source: SpillSource,
    /// 调用方建议的基名（如 `web_fetch-result.txt`）。后端把它净化为单个安全
    /// 路径段——是提示，绝不是路径。
    pub suggested_name: String,
    /// 待持久化的完整文本（UTF-8）。
    pub content: String,
}

/// 一个已保存的 spill artifact：locator、字节长度与后端专属的读取指引。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpillRef {
    pub locator: SpillLocator,
    pub bytes: usize,
    pub retrieval_hint: String,
}

/// 把调用方建议名净化为单个安全路径段：仅保留字母数字与 `-_.`，其余（含
/// 路径分隔符与 `..` 穿越）折叠为 `_`；净化为空则回退 `spill.txt`；超长截断
/// 并保留扩展名。
pub fn sanitize_segment(name: &str) -> String {
    const MAX_LEN: usize = 96;
    let base: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' })
        .collect();
    // 必须含字母/数字且非空：全点号/纯下划线（Windows 保留名形态）回退默认名。
    let has_alnum = base.chars().any(|c| c.is_ascii_alphanumeric());
    let candidate = base.trim_matches(['.', '_']);
    let mut safe: String =
        if has_alnum && !candidate.is_empty() { candidate.into() } else { "spill.txt".into() };
    if safe.len() > MAX_LEN {
        // 截断时优先保留扩展名，让消费方仍能识别类型。
        let ext =
            safe.rsplit_once('.').filter(|(stem, ext)| !stem.is_empty() && !ext.is_empty() && ext.len() <= 8);
        safe = match ext {
            Some((_, ext)) => format!("{}.{ext}", &safe[..MAX_LEN - ext.len() - 1]),
            None => safe[..MAX_LEN].into(),
        };
    }
    safe
}

/// spill 文件服务：`<root>/<owner>/<sanitized-name>`（owner = 会话 id）。
pub struct SpillService {
    root: PathBuf,
}

impl SpillService {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// 落盘一份文本并返回 [`SpillRef`]。父目录按需创建；同名覆盖（幂等，
    /// 同一 call 重放不产生重复文件）。失败 warn + `None`，调用方降级回填。
    pub fn save(&self, req: &SaveTextSpill) -> Option<SpillRef> {
        let name = sanitize_segment(&req.suggested_name);
        let dir = self.owner_dir(&req.owner);
        let path = dir.join(&name);
        let written = fs::create_dir_all(&dir).and_then(|()| fs::write(&path, &req.content));
        if let Err(err) = written {
            tracing::warn!(
                owner = %req.owner.session_id,
                name = %name,
                error = %err,
                "tool spill write failed; caller will fall back to inline content"
            );
            return None;
        }
        Some(SpillRef {
            locator: SpillLocator(path.to_string_lossy().into_owned()),
            bytes: req.content.len(),
            retrieval_hint: "The full content is on disk; read it back with the file read tool \
                             to recover the omitted part."
                .into(),
        })
    }

    /// 会话销毁：删除该 owner 的 spill 目录（文件生命周期 = 会话生命周期）。
    pub fn remove_owner(&self, owner: &SpillOwner) {
        let _ = fs::remove_dir_all(self.owner_dir(owner));
    }

    fn owner_dir(&self, owner: &SpillOwner) -> PathBuf {
        self.root.join(owner.session_id.as_str())
    }
}

/// 把落盘通知拼接到留存预览之后，保持持久化拼写：
/// `(Omitted N bytes.[ Omitted M images.] Full formatted result stored at: <locator>. <hint>)`。
/// `omitted` 为 [`Omitted::None`] 时不产生省略子句（通知只剩定位段）。
pub fn format_spill_notice(omitted: Omitted, images: usize, r: &SpillRef) -> String {
    let omission = describe_omitted(omitted, RetentionUnit::Bytes);
    let image_notice =
        if images > 0 { format!(" Omitted {images} images.") } else { String::new() };
    format!(
        "({omission}{image_notice} Full formatted result stored at: {}. {})",
        r.locator.as_str(),
        r.retrieval_hint
    )
}

#[cfg(test)]
#[path = "spill_tests.rs"]
mod tests;
