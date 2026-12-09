//! 团队共识工具：`ConsensusDraftWrite` / `Review` / `Conclude` / `Read`。

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::types::ToolCall;

use crate::agent_team::consensus;
use crate::agent_team::model::{ConsensusState, MemberPhase, TeamConsensus};

use super::{native_result, now_ms, TeamToolBase};

/// `ConsensusDraftWrite` — 提交共识草案（身份注入为提出者）。
pub(crate) struct ConsensusDraftWrite {
    base: TeamToolBase,
}

impl AgentTool for ConsensusDraftWrite {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "ConsensusDraftWrite".into(),
            description: Some(
                "Submit a consensus draft for the team. Only allowed when there is no active \
                 draft. The caller is recorded as the draft author and cannot vote on their own \
                 draft. Arguments: { draft: string }."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "draft": { "type": "string", "description": "The consensus draft text." }
                },
                "required": ["draft"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("agent_team")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = self.run(arguments).await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

impl ConsensusDraftWrite {
    pub(crate) fn new(base: TeamToolBase) -> Self {
        Self { base }
    }

    /// 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
    async fn run(&self, arguments: Value) -> Result<Value, String> {
        let draft = arguments
            .get("draft")
            .and_then(Value::as_str)
            .ok_or_else(|| "ConsensusDraftWrite: missing `draft`".to_string())?;
        // 除作者外的参与成员：为空（单人团队 / 定向启动仅作者参与）时无人可审核，
        // 草案即结论，直接推进到 Approved，避免共识永久停在 AwaitingReview。
        let other_active = self
            .base
            .store
            .load_team(&self.base.team_id)?
            .members
            .iter()
            .filter(|m| m.phase == MemberPhase::Active && m.member_id != self.base.member_id)
            .count();
        let (state, draft_author) =
            self.base
                .store
                .mutate_consensus(&self.base.team_id, |consensus| {
                    consensus::submit_draft(consensus, &self.base.member_id, draft, &now_ms())?;
                    if other_active == 0 {
                        consensus.state = ConsensusState::Approved;
                    }
                    Ok((consensus.state, consensus.draft_author.clone()))
                })?;
        self.base.notify_action(if other_active == 0 {
            "提交共识草案（无其他参与成员，直接达成共识）".into()
        } else {
            "提交共识草案，等待其他成员审核".into()
        });
        Ok(json!({ "ok": true, "state": state, "draft_author": draft_author }))
    }
}

/// `ConsensusReview` — 审核共识草案（身份注入为审核者，提出者不能自证）。
pub(crate) struct ConsensusReview {
    base: TeamToolBase,
}

impl AgentTool for ConsensusReview {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "ConsensusReview".into(),
            description: Some(
                "Vote on the current consensus draft. The caller must not be the draft author. \
                 approve: true | false, with an optional comment. When all non-author members \
                 approve, the consensus reaches 'approved'; any rejection moves it to 'failed'. \
                 Arguments: { approve, comment? }."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "approve": { "type": "boolean" },
                    "comment": { "type": "string" }
                },
                "required": ["approve"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("agent_team")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = self.run(arguments).await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

impl ConsensusReview {
    pub(crate) fn new(base: TeamToolBase) -> Self {
        Self { base }
    }

    /// 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
    async fn run(&self, arguments: Value) -> Result<Value, String> {
        let approve = arguments
            .get("approve")
            .and_then(Value::as_bool)
            .ok_or_else(|| "ConsensusReview: missing `approve`".to_string())?;
        let comment = arguments
            .get("comment")
            .and_then(Value::as_str)
            .map(str::to_string);
        // 参与成员 id 列表（供全员判定；只读，无需进事务）。
        // 仅 `phase == Active` 成员参与通过判定：定向启动未入选（inactive）成员
        // 不回票，若计入「全员」则共识永远停在 AwaitingReview。
        let member_ids: Vec<String> = self
            .base
            .store
            .load_team(&self.base.team_id)?
            .members
            .iter()
            .filter(|m| m.phase == MemberPhase::Active)
            .map(|m| m.member_id.clone())
            .collect();
        let (state, reviews) =
            self.base
                .store
                .mutate_consensus(&self.base.team_id, |consensus| {
                    let state = consensus::submit_review(
                        consensus,
                        &self.base.member_id,
                        approve,
                        comment.as_deref(),
                        &member_ids,
                        &now_ms(),
                    )?;
                    Ok((state, consensus.reviews.clone()))
                })?;
        self.base.notify_action(format!(
            "对共识草案投票：{}",
            if approve { "同意" } else { "反对" }
        ));
        Ok(json!({ "ok": true, "state": state, "reviews": reviews }))
    }
}

/// `ConsensusConclude` — 定稿共识（进入 `Concluded`，写入最终结论）。
pub(crate) struct ConsensusConclude {
    base: TeamToolBase,
}

impl AgentTool for ConsensusConclude {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "ConsensusConclude".into(),
            description: Some(
                "Finalize the consensus after it has been approved. Writes the final conclusion \
                 (defaults to the draft text) and moves the consensus to 'concluded'. Only \
                 allowed when the consensus is in 'approved' state. Arguments: { conclusion? }."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "conclusion": { "type": "string", "description": "Optional final conclusion text." }
                }
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::write("agent_team")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = self.run(arguments).await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

impl ConsensusConclude {
    pub(crate) fn new(base: TeamToolBase) -> Self {
        Self { base }
    }

    /// 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
    async fn run(&self, arguments: Value) -> Result<Value, String> {
        let conclusion = arguments.get("conclusion").and_then(Value::as_str);
        let (state, final_conclusion) =
            self.base
                .store
                .mutate_consensus(&self.base.team_id, |consensus| {
                    consensus::conclude(consensus, conclusion, &now_ms())?;
                    Ok((consensus.state, consensus.conclusion.clone()))
                })?;
        self.base.notify_action("宣告共识定稿".into());
        Ok(json!({
            "ok": true,
            "state": state,
            "conclusion": final_conclusion,
        }))
    }
}

/// `ConsensusRead` — 读取当前共识状态（草案/审核/结论）。
pub(crate) struct ConsensusRead {
    base: TeamToolBase,
}

impl AgentTool for ConsensusRead {
    fn definition(&self) -> ava_providers::types::ToolDefinition {
        ava_providers::types::ToolDefinition {
            name: "ConsensusRead".into(),
            description: Some(
                "Read the current team consensus state: the draft, its author, all reviews, and \
                 the conclusion (if any). No arguments."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("agent_team")
    }

    fn execute(
        &self,
        _call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let value = self.run().await.map_err(ToolFailure::message)?;
            Ok(native_result(value))
        })
    }
}

impl ConsensusRead {
    pub(crate) fn new(base: TeamToolBase) -> Self {
        Self { base }
    }

    /// 执行体（错误保持 String，由原生 execute 统一归一 [`ToolFailure`]）。
    async fn run(&self) -> Result<Value, String> {
        let consensus = self
            .base
            .store
            .load_consensus(&self.base.team_id)
            .unwrap_or_else(|_| TeamConsensus::empty(&self.base.team_id));
        Ok(json!({
            "state": consensus.state,
            "draft": consensus.draft,
            "draft_author": consensus.draft_author,
            "reviews": consensus.reviews,
            "conclusion": consensus.conclusion,
        }))
    }
}
