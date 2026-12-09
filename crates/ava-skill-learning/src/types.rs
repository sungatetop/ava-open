//! 数据模型。

use serde::{Deserialize, Serialize};

/// 学习作用域。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillLearningScope {
    Project,
    Global,
}

/// 观察事件类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationEvent {
    UserMessage,
    AssistantMessage,
    ToolStart,
    ToolComplete,
}

/// 观察结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationOutcome {
    Success,
    Failure,
    Unknown,
    Interrupted,
}

/// 直觉领域。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstinctDomain {
    Workflow,
    Testing,
    Debugging,
    CodeStyle,
    Security,
    Git,
    Project,
}

impl InstinctDomain {
    pub fn as_str(&self) -> &'static str {
        match self {
            InstinctDomain::Workflow => "workflow",
            InstinctDomain::Testing => "testing",
            InstinctDomain::Debugging => "debugging",
            InstinctDomain::CodeStyle => "code-style",
            InstinctDomain::Security => "security",
            InstinctDomain::Git => "git",
            InstinctDomain::Project => "project",
        }
    }
}

/// 直觉状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstinctStatus {
    Pending,
    Active,
    Stale,
    Superseded,
    Retired,
    Archived,
    ConflictHold,
}

/// 直觉来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstinctSource {
    SessionObservation,
    RepoAnalysis,
    Imported,
}

/// 一条会话观察。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillObservation {
    pub id: String,
    pub timestamp: String,
    pub event: ObservationEvent,
    pub session_id: String,
    pub project_id: String,
    pub project_name: String,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_input: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<ObservationOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u64>,
    /// 脱敏后内容指纹（sha256 of event+tool_name+tool_input+tool_output+message_text，
    /// 用于观察去重与完整性比对）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
}

/// 一条可复用「直觉」。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Instinct {
    pub id: String,
    pub trigger: String,
    pub action: String,
    pub confidence: f64,
    pub domain: InstinctDomain,
    pub source: InstinctSource,
    pub scope: SkillLearningScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub evidence: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_outcome: Option<ObservationOutcome>,
    pub created_at: String,
    pub updated_at: String,
    pub status: InstinctStatus,
}

/// 生成的 skill 草稿。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearnedSkillDraft {
    pub name: String,
    pub description: String,
    pub scope: SkillLearningScope,
    pub source_instinct_ids: Vec<String>,
    pub confidence: f64,
    pub content: String,
    pub output_path: String,
}

/// 生成的 agent 草稿（`output_path` 为 agents 目录，
/// 文件为 `<name>.md` 扁平布局）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearnedAgentDraft {
    pub name: String,
    pub description: String,
    pub scope: SkillLearningScope,
    pub source_instinct_ids: Vec<String>,
    pub confidence: f64,
    pub content: String,
    pub output_path: String,
}
