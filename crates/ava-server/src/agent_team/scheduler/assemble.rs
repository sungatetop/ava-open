//! 成员 run 句柄装配（启动与运行中扩员共用）。

use ava_harness::transcript::Session;

use super::*;

impl TeamRuntime {
    /// 装配单个成员的 run 句柄（阶段四自 start 抽取，供运行中扩员复用）。
    ///
    /// 成员会话：已有持久身份则恢复既有 transcript（成员 Session id 即持久身份，
    /// 对齐 dsh「成员是 continuable child session」）；身份缺失或恢复失败（文件
    /// 被删/损坏）则新建并回写 `member.session_id`（调用方对比前后判定 dirty 并
    /// 持久化 team.json）。绑定团队工具（store + 身份 + 花名册 + 动作/定向消息
    /// 通道）与成员隔离 todo 路径；静态简报在句柄装配期绑定。
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn assemble_member(
        sessions: &Arc<crate::sessions::SessionService>,
        partition: &ava_harness::transcript::UserPartition,
        store: &AgentTeamStore,
        team_id: &str,
        team_ws: &std::path::Path,
        member: &mut TeamMember,
        roster: &[(String, String)],
        action_tx: mpsc::UnboundedSender<(String, String)>,
        message_tx: mpsc::UnboundedSender<MemberMessage>,
        briefing: String,
    ) -> Result<(String, Arc<SessionRunHandle>), String> {
        let members_dir = store.members_dir(team_id);
        let member_session = match member.session_id.as_deref() {
            Some(id) => {
                let path = members_dir.join(format!("{id}.jsonl"));
                match Session::load(&path, team_ws) {
                    Ok(session) => session,
                    Err(e) => {
                        tracing::warn!(
                            team = %team_id,
                            member = %member.member_id,
                            session = %id,
                            error = %e,
                            "恢复成员会话失败，回退新建"
                        );
                        member.session_id = None;
                        Self::create_member_session(&members_dir, team_ws, member).await?
                    }
                }
            }
            None => Self::create_member_session(&members_dir, team_ws, member).await?,
        };
        // 团队工具：注入当前成员（绑定 store + 身份 + 花名册），供操作任务板/共识。
        let tools = team_tools(
            store.clone(),
            team_id,
            &member.member_id,
            roster.to_vec(),
            action_tx,
            message_tx,
        );
        // 成员 TodoWrite 落盘：团队工作空间内按成员隔离（`.todos/<memberId>.json`），
        // 待办随团队工作空间留存、成员间互不混淆（文件名经净化防路径逃逸）。
        let todo_path = team_ws
            .join(".todos")
            .join(format!("{}.json", member_todo_file_stem(&member.member_id)));
        // 成员会话归属当前座位分区（未登录回退公共根，P5 座位显式化）。
        let handle = sessions
            .build_team_member_handle(
                partition,
                team_ws,
                member_session,
                tools,
                todo_path,
                briefing,
                member.model.clone(),
            )
            .await
            .map_err(|e| format!("构建成员 {} 的 run 句柄失败: {e}", member.name))?;
        Ok((member.member_id.clone(), handle))
    }

    /// 新建成员会话并回写持久身份（`Session::start` 仅生成 id，落盘一条 meta
    /// 触发持久化）。
    pub(crate) async fn create_member_session(
        members_dir: &std::path::Path,
        team_ws: &std::path::Path,
        member: &mut TeamMember,
    ) -> Result<Session, String> {
        let mut session =
            Session::start(members_dir, team_ws).map_err(|e| format!("创建成员会话失败: {e}"))?;
        member.session_id = Some(session.session_id.clone());
        session
            .append_notice(
                &ava_harness::transcript::next_uuid(),
                "session_start",
                "团队成员会话已创建",
            )
            .map_err(|e| format!("落盘成员会话 meta 失败: {e}"))?;
        Ok(session)
    }
}

/// 成员 TodoWrite 落盘文件名主干：`member_id` 净化为安全文件名。
///
/// `member_id` 形如 `member-{用户命名}`，可能包含文件系统非法字符或路径分隔符；
/// 仅保留字母/数字/`-`/`_`（含 Unicode 字母，如中文成员名），其余折叠为 `_`，
/// 防止 `../` 逃逸与跨成员文件混淆。
pub(crate) fn member_todo_file_stem(member_id: &str) -> String {
    let sanitized: String = member_id
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = sanitized.trim_matches('_');
    if trimmed.is_empty() {
        "member".to_string()
    } else {
        trimmed.to_string()
    }
}
