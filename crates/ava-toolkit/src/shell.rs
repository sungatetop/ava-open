//! Shell 工具（按平台命名：Windows `PowerShell` / Unix `Bash`）。
//!
//! 高风险（需审批）、带输出留存：超限保留尾部，完整原文经
//! [`crate::spill_policy`] 落盘 spill 文件（装配注入 [`SpillService`] 时），
//! 预览拼接省略子句与恢复指引。这里用
//! `std::process::Command` 单次执行（非持久 shell），为后续 `ava-shell` 的持久
//! executor 预留接口。
//!
//! 原生 [`AgentTool`] 形态（设计 §5.8）：取消令牌触发时
//! 终止进程树并返回部分输出（协作式取消）；增量输出经
//! `ToolPartial` 进度回调流出（前端实时可见）。
//!
//! 后台与超时晋升（对齐 dsh jobs）：所有任务经
//! [`BackgroundManager::start_job`](crate::background::BackgroundManager::start_job)
//! 进入 job 运行时（所有权内建于 spawn）。前台等待是**事件驱动**的
//! [`JobRegistry::wait`] 有界等待切片，不做 sleep 轮询；超时不杀进程，
//! 晋升为后台任务并给出 wait 指引，完成时经会话通知自动可达。

use std::sync::Arc;

use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolPartial, ToolProgressFn};
use ava_providers::{ToolCall, ToolDefinition};
use ava_harness::tools::ToolMetadata;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::background::{BackgroundManager, SpawnSpec};
use crate::exec_policy::{argv_of, default_policy, Decision, ExecPolicy};
use crate::jobs::{JobKind, JobSpec, SessionId};
use crate::native::{arg_str, finalize};
use crate::retention::TextStrategy;
use crate::spill::{SaveTextSpill, SpillOwner, SpillSource, SpillService};
use crate::spill_policy::{BoundedText, retain_with_spill};
use crate::sandbox::{
    assemble_sandbox, backend_of, deny_reason_of, record_sandbox_violation,
    sandbox_exec_mode, snippet_of, CommandRisk, ExecModeSource, SandboxEscalationDecision,
    SandboxEscalationRequest, SandboxEscalator, SandboxExecMode,
    FileSystemSandboxViolation, FileSystemSandboxPolicy, SandboxManager, SandboxViolationEvent,
    SandboxablePreference, SandboxTransformRequest, should_sandbox,
};
use crate::workspace::{Resolved, Workspace};

/// 输出字节预算：超限保留尾部（判定信息集中在末尾），完整原文落盘
/// spill 文件供模型重读（见 [`RunShell::bounded_output`]）。
const MAX_OUTPUT_BYTES: usize = 20_000;
/// 前台等待切片：事件驱动等待的最小粒度（期间做增量输出排空与取消检查）。
const WAIT_SLICE: std::time::Duration = std::time::Duration::from_millis(150);

#[derive(Clone)]
pub struct RunShell {
    workspace: Arc<Workspace>,
    // 工具名按平台命名：Windows 用 `PowerShell`，Unix 用 `Bash`。
    name: &'static str,
    // 声明式执行策略：执行前校验命令，Forbidden 直接拦截。
    policy: Arc<ExecPolicy>,
    // 沙箱抽象：将执行请求转换为受沙箱约束的计划（当前为无沙箱后端）。
    sandbox: Arc<dyn SandboxManager>,
    // 沙箱执行模式（用户设置「命令是否统一在沙箱中执行」的唯一控制点）。
    exec_mode: SandboxExecMode,
    // 执行模式动态源（会话审批档位联动 seam）：Some 时每次执行前解析生效
    // 模式（如 Full 档直通），优先于静态 `exec_mode`；None 维持静态设置。
    exec_mode_source: Option<Arc<dyn ExecModeSource>>,
    // 后台任务的归属会话（所有权内建于 spawn；装配时按会话注入）。
    owner: SessionId,
    // spill 服务（装配期注入数据根）：超限完整输出落盘供模型重读；缺省为
    // 纯有界化（无恢复路径）。
    spill: Option<Arc<SpillService>>,
    // 沙箱拒绝升级器（fail-closed 升级通道 seam）：沙箱拒绝时请求宿主审批，
    // allowed → 直通重放；deny / 未注入 → 维持 fail-closed（拒绝原样回填）。
    escalator: Option<Arc<dyn SandboxEscalator>>,
}

impl RunShell {
    pub fn new(workspace: Arc<Workspace>) -> Self {
        let name = if cfg!(windows) { "PowerShell" } else { "Bash" };
        Self {
            workspace,
            name,
            policy: Arc::new(default_policy()),
            sandbox: assemble_sandbox(),
            exec_mode: sandbox_exec_mode(),
            exec_mode_source: None,
            owner: SessionId::new("default"),
            spill: None,
            escalator: None,
        }
    }

    /// 注入归属会话（后台任务与 wait/kill/list 均按 owner 隔离）。
    pub fn with_owner(mut self, owner: SessionId) -> Self {
        self.owner = owner;
        self
    }

    /// 覆盖默认执行策略（用于按会话/租户注入自定义策略）。
    pub fn with_policy(mut self, policy: Arc<ExecPolicy>) -> Self {
        self.policy = policy;
        self
    }

    /// 覆盖默认沙箱后端。
    pub fn with_sandbox(mut self, sandbox: Arc<dyn SandboxManager>) -> Self {
        self.sandbox = sandbox;
        self
    }

    /// 覆盖沙箱执行模式（`auto` / `sandboxed` / `direct`；缺省 `auto`）。
    pub fn with_exec_mode(mut self, mode: SandboxExecMode) -> Self {
        self.exec_mode = mode;
        self
    }

    /// 注入执行模式动态源（会话审批档位联动）：每次执行前解析生效模式
    /// （如 Full 档 → [`SandboxExecMode::DirectAll`] 直通），优先于静态
    /// `exec_mode`。
    pub fn with_exec_mode_source(mut self, source: Arc<dyn ExecModeSource>) -> Self {
        self.exec_mode_source = Some(source);
        self
    }

    /// 注入 spill 服务（数据根由装配方注入，如 `<data_dir>/spill`）：超限的
    /// 完整输出落盘 `<root>/<owner>/<call>.txt` 并在预览中给出路径与恢复指引。
    pub fn with_spill(mut self, spill: Arc<SpillService>) -> Self {
        self.spill = Some(spill);
        self
    }

    /// 注入沙箱拒绝升级器：`sandbox_denied` 时请求宿主审批（审批卡下发由
    /// 宿主侧升级器负责）；allowed → 直通重放（JSON 标 `escalated: true`），
    /// deny → fail-closed（拒绝原样回填）。
    pub fn with_escalator(mut self, escalator: Arc<dyn SandboxEscalator>) -> Self {
        self.escalator = Some(escalator);
        self
    }
}

impl AgentTool for RunShell {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.name.into(),
            description: Some(
                "Run a shell command in the workspace. Always give a short `description` of what \
                 the command does before `command` — it is the step label in the UI. Output \
                 longer than the limit keeps the END (where verdicts are); the omitted full \
                 output is saved to a file whose path is included in the result. High-risk \
                 (needs approval). For long-running commands (dev servers, watch tasks, long \
                 builds) set run_in_background: true — you get a task_id immediately and can \
                 wait for completion or read output via BackgroundShell."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "description": { "type": "string", "description": "Short, human-readable summary of what this command does: 5-10 words in active voice (e.g. \"List files in current directory\", \"Install package dependencies\"). Shown as the step label in the UI." },
                    "command": { "type": "string" },
                    "timeout_seconds": { "type": "integer", "description": "Max seconds (default 120, max 600)." },
                    "run_in_background": { "type": "boolean", "description": "Set true for long-running commands (dev servers, watchers, streaming builds). Returns a task_id immediately; the job notifies on completion, or wait in place via BackgroundShell {action:\"wait\"}. Do NOT append '&' — the command already runs detached." }
                },
                "required": ["description", "command"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata {
            risk_level: "high".into(),
            requires_approval: true,
            category: "shell".into(),
        }
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let call_id = call.id.clone();
        let this = self.clone();
        let cancel = cancel.clone();
        Box::pin(async move { this.run(arguments, &call_id, &cancel, update).await })
    }
}

impl RunShell {
    async fn run(
        &self,
        arguments: Value,
        call_id: &str,
        cancel: &CancellationToken,
        update: ToolProgressFn,
    ) -> Result<AgentToolResult, ToolFailure> {
        let command = arg_str(&arguments, "command", "shell")?;
        let timeout = arguments
            .get("timeout_seconds")
            .and_then(Value::as_u64)
            .unwrap_or(120)
            .min(600);

        // 声明式执行策略：命令执行前校验，Forbidden 直接拦截（纵深防御，即使
        // 权限被绕过也拒绝执行）。
        let argv = argv_of(command);
        match self.policy.check(&argv) {
            Decision::Forbidden => {
                let reason = self.policy.reason(&argv).map(|(r, _)| r.reason).unwrap_or("");
                return Ok(finalize(json!({
                    "command": command,
                    "error": format!("command blocked by execution policy ({reason})"),
                    "blocked": true,
                })));
            }
            Decision::Allow | Decision::Prompt => {}
        }

        // 在授权根内执行（cwd 用主根，若命令指定了子目录则校验）。
        let cwd = if let Some(dir) = arguments.get("cwd").and_then(Value::as_str) {
            match self.workspace.resolve(dir) {
                Resolved::Within { abs, .. } => abs,
                _ => return Ok(finalize(json!({ "error": "path escapes the workspace" }))),
            }
        } else {
            self.workspace.primary().to_path_buf()
        };

        // 后台模式：立即返回 task_id，任务进入 job 运行时（进程后端，非 ConPTY）。
        // 统一走进程后端——Windows ConPTY 下 `powershell -EncodedCommand` 执行完
        // 脚本后进程不退出，`child.wait()` 永不返回；普通管道则可靠退出。
        if arguments.get("run_in_background").and_then(Value::as_bool).unwrap_or(false) {
            let id = self.spawn_job(command, shell().into(), shell_args(command), cwd.clone())?;
            return Ok(finalize(json!({
                "command": command,
                "task_id": id.to_string(),
                "cwd": cwd.to_string_lossy(),
                "background": true,
            })));
        }

        // 前台命令：任务同样进入 job 运行时，前台用事件驱动等待切片收尾；
        // 超时不杀进程——晋升为后台任务（进程不中断），返回 task_id。
        let proxy_cfg = crate::sandbox::network_proxy_config();
        let proxy_env = crate::sandbox::network_proxy_env(&proxy_cfg);
        let net_policy = crate::sandbox::network_policy_for_mode(&proxy_cfg);
        let req = SandboxTransformRequest {
            program: shell().into(),
            args: shell_args(command),
            cwd: Some(cwd.to_string_lossy().into_owned()),
            env: proxy_env,
            fs: FileSystemSandboxPolicy::default(),
            net: net_policy,
            preference: SandboxablePreference::Auto,
        };

        // 契约化沙箱执行（P1b）：按 exec_mode + 命令风险分流——写类命令走
        // `sandbox.exec()`（进程沙箱，结构化拒绝信号），纯读命令直通。
        //
        // 生效模式优先取动态源（会话审批档位联动）：宿主把「档位 → 沙箱模式」
        // 映射封装在 `ExecModeSource` 中（如 Full 档完全放行 → `DirectAll`，
        // 真正直通执行）；无动态源时用静态 `exec_mode` 设置。
        let exec_mode = self.effective_exec_mode();
        let risk = CommandRisk::of(command);
        if should_sandbox(exec_mode, risk) {
            // exec 契约：args[0] 为待执行的命令文本（单元素约定），沙箱后端
            // 将其作为脚本文本直传方言解释器。完整 argv（powershell
            // -NoProfile -EncodedCommand …）仅供 transform / 直通链路使用；
            // 混入 exec 会被 join 成 `powershell.exe -c "-NoProfile …"`，
            // 参数被当作脚本执行（真实命令从未运行）。
            let exec_req = SandboxTransformRequest {
                args: vec![command.to_string()],
                ..req.clone()
            };
            let result = self.sandbox.exec(exec_req, exec_mode, risk).await;
            let reason = result
                .denial_reason
                .clone()
                .unwrap_or_else(|| deny_reason_of(&result.stderr).as_str().to_string());
            if result.sandbox_denied {
                record_sandbox_violation(&SandboxViolationEvent::FileSystem(
                    FileSystemSandboxViolation {
                        backend: backend_of(self.sandbox.sandbox_type()),
                        reason: deny_reason_of(&reason),
                        path: None,
                        output_snippet: snippet_of(&result.stderr),
                    },
                ));
                // fail-closed 升级通道：沙箱拒绝 → 请求宿主审批；allowed →
                // 直通重放（JSON 标 `escalated: true`），deny / 未注入 →
                // 维持 fail-closed（拒绝原样回填）。
                if let Some(escalator) = &self.escalator {
                    let escalation = SandboxEscalationRequest {
                        command: command.to_string(),
                        denial_reason: reason,
                        tool_call_id: Some(call_id.to_string()),
                    };
                    if let SandboxEscalationDecision::AllowedOnce =
                        escalator.escalate(&escalation).await
                    {
                        // 直通重放：重新 transform 一次（沙箱后端为透传；
                        // 不经 `exec`，隔离不再施加）。
                        let exec = self
                            .sandbox
                            .transform(req)
                            .map_err(|err| {
                                ToolFailure::message(format!(
                                    "sandbox transform failed: {err}"
                                ))
                            })?;
                        let mut result = self
                            .run_direct(
                                command,
                                exec.program,
                                exec.args,
                                exec.cwd,
                                cwd,
                                timeout,
                                call_id,
                                cancel.clone(),
                                update,
                            )
                            .await?;
                        result.details["escalated"] = json!(true);
                        return Ok(result);
                    }
                }
            }
            let bounded = self.bounded_output(&result.stdout, call_id);
            return Ok(finalize(json!({
                "command": command,
                "cwd": cwd.to_string_lossy(),
                "exit_code": result.exit_code,
                "output": bounded.text,
                "truncated": bounded.truncated,
                "timed_out": result.timed_out,
                "sandbox_denied": result.sandbox_denied,
                "denial_reason": result.denial_reason,
            })));
        }

        let exec = self
            .sandbox
            .transform(req)
            .map_err(|err| ToolFailure::message(format!("sandbox transform failed: {err}")))?;
        self.run_direct(
            command,
            exec.program,
            exec.args,
            exec.cwd,
            cwd,
            timeout,
            call_id,
            cancel.clone(),
            update,
        )
        .await
    }

    /// 直通执行（job 运行时，事件驱动等待切片）：超时晋升为后台任务并给出
    /// wait 指引；终态回填结构化结果。沙箱拒绝升级（allowed-once）重放与
    /// 直通分支共用本路径。
    #[allow(clippy::too_many_arguments)]
    async fn run_direct(
        &self,
        command: &str,
        exec_program: String,
        exec_args: Vec<String>,
        exec_cwd: Option<String>,
        cwd: std::path::PathBuf,
        timeout: u64,
        call_id: &str,
        cancel: CancellationToken,
        update: ToolProgressFn,
    ) -> Result<AgentToolResult, ToolFailure> {
        let current_dir =
            exec_cwd.clone().map(std::path::PathBuf::from).unwrap_or_else(|| cwd.clone());
        let job_id = self.spawn_job(command, exec_program, exec_args, current_dir)?;

        let registry = self.manager().registry();
        let owner = &self.owner;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout);
        let mut acc = String::new();
        let mut view;
        loop {
            // 事件驱动等待切片：settle 或切片超时即返回投影（超时是正常结果）。
            view = registry
                .wait(&job_id, owner, WAIT_SLICE)
                .await
                .map_err(|e| ToolFailure::message(e.to_string()))?;
            // 托管游标增量排空：进度流实时流出（消费游标由 registry 持有）。
            drain_output(&registry, job_id, owner, &mut acc, Some(&update));
            if view.status.is_terminal() {
                break;
            }
            if cancel.is_cancelled() {
                return Ok(
                    self.cancel_running(&registry, &job_id, command, &cwd, &mut acc, call_id).await
                );
            }
            if std::time::Instant::now() > deadline {
                // 晋升：进程不中断，返回 task_id 与 dsh 同构的等待指引。
                let bounded = self.bounded_output(&acc, call_id);
                let task = job_id.to_string();
                return Ok(finalize(json!({
                    "command": command,
                    "cwd": cwd.to_string_lossy(),
                    "task_id": task,
                    "background": true,
                    "output": bounded.text,
                    "truncated": bounded.truncated,
                    "timed_out": true,
                    "message": format!(
                        "command still running after {timeout}s — promoted to background job {task} \
                         (still running, NOT terminated). Continue with other steps; you will be \
                         notified automatically when it finishes. To wait in place, call \
                         BackgroundShell {{\"action\":\"wait\",\"task_id\":\"{task}\",\"timeout_seconds\":120}}. \
                         Do NOT poll output in a sleep loop."),
                })));
            }
        }
        // 终态：最后一次排空（结算前 reader 已 EOF，环内即全部输出）。
        drain_output(&registry, job_id, owner, &mut acc, None);
        let exit_code =
            view.outcome.as_ref().and_then(|o| o.exit_code).unwrap_or(1);

        // 结果规范化边界：有界化 + spill 引用化（通知拼进 output）。直通
        // 命令不进沙箱，无拒绝语义；拒绝检测收敛到 exec 消费分支。
        let bounded = self.bounded_output(&acc, call_id);
        let text = &bounded.text;
        let truncated = bounded.truncated;

        Ok(finalize(json!({
            "command": command,
            "cwd": cwd.to_string_lossy(),
            "exit_code": exit_code,
            "output": text,
            "truncated": truncated,
            "timed_out": false,
        })))
    }

    fn manager(&self) -> Arc<BackgroundManager> {
        BackgroundManager::shared()
    }

    /// 生效沙箱执行模式：动态源优先（会话审批档位联动 seam），缺省用静态设置。
    fn effective_exec_mode(&self) -> SandboxExecMode {
        self.exec_mode_source
            .as_ref()
            .map_or(self.exec_mode, |source| source.effective_exec_mode())
    }

    /// 以 job 身份启动命令（所有权内建：owner = 装配时注入的会话）。
    fn spawn_job(
        &self,
        command: &str,
        program: String,
        args: Vec<String>,
        cwd: std::path::PathBuf,
    ) -> Result<crate::jobs::JobId, ToolFailure> {
        self.manager()
            .start_job(
                JobSpec { kind: JobKind::Bash, label: command.into(), owner: self.owner.clone() },
                SpawnSpec { program, args, cwd, env: Vec::new(), display: command.into() },
            )
            .map_err(|e| ToolFailure::message(e.to_string()))
    }

    /// 协作式取消：终止进程树（registry.kill → cancel 钩子），返回部分输出。
    async fn cancel_running(
        &self,
        registry: &Arc<crate::jobs::JobRegistry>,
        job_id: &crate::jobs::JobId,
        command: &str,
        cwd: &std::path::Path,
        acc: &mut String,
        call_id: &str,
    ) -> AgentToolResult {
        let _ =
            registry.kill(job_id, &self.owner, "cancelled by user", crate::jobs::KillOrigin::System);
        let _ = registry.wait(job_id, &self.owner, std::time::Duration::from_secs(2)).await;
        drain_output(registry, *job_id, &self.owner, acc, None);
        finalize(json!({
            "command": command,
            "cwd": cwd.to_string_lossy(),
            "output": self.bounded_output(acc, call_id).text,
            "cancelled": true,
            "message": "command cancelled by user; process tree terminated.",
        }))
    }

    /// 结果规范化边界：retention 有界化 + spill 引用化（超限完整输出落盘，
    /// 预览拼接省略子句与恢复指引；落盘失败原样回填，见 [`crate::spill_policy`]）。
    fn bounded_output(&self, acc: &str, call_id: &str) -> BoundedText {
        let strategy = TextStrategy::Tail { max_bytes: MAX_OUTPUT_BYTES };
        match &self.spill {
            Some(service) => {
                let req = SaveTextSpill {
                    owner: SpillOwner { session_id: self.owner.clone() },
                    source: SpillSource::Tool {
                        tool_name: self.name.to_string(),
                        call_id: call_id.to_string(),
                        label: "output".into(),
                    },
                    suggested_name: format!("{}-output.txt", self.name.to_lowercase()),
                    content: acc.to_string(),
                };
                retain_with_spill(acc, strategy, Some((service, &req)))
            }
            None => retain_with_spill(acc, strategy, None),
        }
    }
}

/// 托管游标增量排空：消费读推进 registry 游标，增量经 `update` 流出并累积。
fn drain_output(
    registry: &Arc<crate::jobs::JobRegistry>,
    job_id: crate::jobs::JobId,
    owner: &SessionId,
    acc: &mut String,
    update: Option<&ToolProgressFn>,
) {
    let Ok(read) = registry.read(&job_id, owner) else { return };
    for chunk in read.chunks {
        if let Some(update) = update {
            update(ToolPartial { text: chunk.text.clone() });
        }
        acc.push_str(&chunk.text);
    }
}

#[cfg(windows)]
fn shell() -> &'static str {
    "powershell.exe"
}

#[cfg(not(windows))]
fn shell() -> &'static str {
    "/bin/bash"
}

#[cfg(windows)]
fn shell_args(command: &str) -> Vec<String> {
    // 背景：ConPTY（伪终端）下 `powershell -EncodedCommand <脚本>` 执行完脚本后不会
    // 自动退出——ConPTY 下子进程 stdin 是伪控制台输入，关闭写端并不等同于关闭 stdin
    // （conpty host 只收到 teardown 请求），`child.wait()` 仍永不返回、会话一直 Running。
    //
    // 修复：让 PowerShell 通过自身协议退出——在命令尾部追加 `exit $LASTEXITCODE`。
    // `-EncodedCommand`（UTF-16LE Base64）避免命令中的引号/特殊字符被二次解析破坏；
    // `-NonInteractive` 阻止交互式等待。`exit` 显式终止进程，使 `child.wait()` 可靠返回。
    //
    // 输出编码：ava-server 侧（无控制台上下文）spawn 的 PowerShell 管道输出默认
    // 落系统 OEM 代码页（中文系统 CP936/GBK），与 Rust UTF-8 解码假设冲突——
    // transcript 中 tool_result 中文乱码（`fd	`）的根因。脚本前缀强制 UTF-8
    // 输出，使子进程管道字节流稳定为 UTF-8。
    let script = format!(
        "[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; {command}\n; exit $LASTEXITCODE"
    );
    let encoded = base64_utf16le(&script);
    vec![
        "-NoProfile".into(),
        "-NonInteractive".into(),
        "-EncodedCommand".into(),
        encoded,
    ]
}

/// 将命令编码为 PowerShell `-EncodedCommand` 所需的 UTF-16LE Base64 字符串。
/// 避免命令中的引号与特殊字符在 `cmd /c` 层被二次解析。
#[cfg(windows)]
fn base64_utf16le(command: &str) -> String {
    use base64::Engine;
    let utf16: Vec<u16> = command.encode_utf16().collect();
    let bytes: Vec<u8> = utf16.iter().flat_map(|u| u.to_le_bytes()).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[cfg(not(windows))]
fn shell_args(command: &str) -> Vec<String> {
    vec!["-c".into(), command.into()]
}

#[cfg(test)]
#[path = "shell_tests.rs"]
mod tests;
