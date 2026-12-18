//! `shell` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 只覆盖结果规范化边界 [`RunShell::bounded_output`]（进程执行路径不在单测
//! 范围，见 harness 集成测试）。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ava_harness::tool::ToolProgressFn;
use ava_providers::ToolCall;
use tokio_util::sync::CancellationToken;

use crate::jobs::SessionId;
use crate::sandbox::{
    CommandRisk, ExecModeSource, SandboxExecMode, SandboxExecRequest, SandboxExecResult,
    SandboxManager, SandboxTransformError, SandboxTransformRequest, SandboxType,
    SandboxEscalationDecision, SandboxEscalationRequest, SandboxEscalator, should_sandbox,
};
use crate::shell::RunShell;
use crate::spill::SpillService;
use crate::workspace::Workspace;

fn tmp_root(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ava_shell_{}_{tag}", std::process::id()))
}

fn tool(root: &Path, spill: bool) -> RunShell {
    let ws = Arc::new(Workspace::new(root.to_string_lossy().as_ref()));
    let base = RunShell::new(ws).with_owner(SessionId::new("s1"));
    if spill {
        base.with_spill(Arc::new(SpillService::new(root.join("spill"))))
    } else {
        base
    }
}

/// 未配置 spill：纯有界化——保留尾部、truncated 为真，无落盘通知。
#[test]
fn bounded_output_without_spill_keeps_tail() {
    let root = tmp_root("no_spill");
    fs::create_dir_all(&root).unwrap();
    let shell = tool(&root, false);
    let acc = "0123456789".repeat(4_000); // 40_000 字节 > 20_000 预算

    let bounded = shell.bounded_output(&acc, "call-1");

    assert!(bounded.truncated);
    assert_eq!(bounded.text.len(), 20_000);
    assert!(!bounded.text.contains("Full formatted result stored at:"));
    assert_eq!(bounded.text, acc[acc.len() - 20_000..]);

    fs::remove_dir_all(&root).unwrap();
}

/// 配置 spill：超限完整输出落盘，预览拼接定位与恢复指引；预算内原样返回。
#[test]
fn bounded_output_with_spill_writes_file_and_appends_notice() {
    let root = tmp_root("spill");
    fs::create_dir_all(&root).unwrap();
    let shell = tool(&root, true);
    let acc = "x".repeat(25_000);

    let bounded = shell.bounded_output(&acc, "call-9");

    assert!(bounded.truncated);
    // spill 基名随 RunShell 平台缺省名（Windows=PowerShell、其余=Bash）。
    #[cfg(windows)]
    let spill_name = "powershell-output.txt";
    #[cfg(not(windows))]
    let spill_name = "bash-output.txt";
    let path = root.join("spill").join("s1").join(spill_name);
    assert!(
        bounded.text.contains(&format!(
            "Full formatted result stored at: {}",
            path.display()
        )),
        "notice must carry the spill locator"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), acc);

    let within = shell.bounded_output("short", "call-10");
    assert_eq!((within.text.as_str(), within.truncated), ("short", false));

    fs::remove_dir_all(&root).unwrap();
}

/// 固定模式动态源（测试替身：宿主「档位 → 沙箱模式」映射的最小实现）。
struct FixedModeSource(SandboxExecMode);

impl ExecModeSource for FixedModeSource {
    fn effective_exec_mode(&self) -> SandboxExecMode {
        self.0
    }
}

/// 无动态源：生效模式 = 静态设置。
#[test]
fn effective_exec_mode_without_source_uses_static_mode() {
    let root = tmp_root("static_mode");
    fs::create_dir_all(&root).unwrap();
    let shell = tool(&root, false).with_exec_mode(SandboxExecMode::SandboxAll);

    assert_eq!(shell.effective_exec_mode(), SandboxExecMode::SandboxAll);

    fs::remove_dir_all(&root).unwrap();
}

/// 有动态源：生效模式 = 动态源返回值（静态设置被覆盖）——「完全放行」档位
/// 必须能真正把执行层切到直通。
#[test]
fn effective_exec_mode_prefers_source_over_static_mode() {
    let root = tmp_root("dynamic_mode");
    fs::create_dir_all(&root).unwrap();
    let shell = tool(&root, false)
        .with_exec_mode(SandboxExecMode::SandboxAll)
        .with_exec_mode_source(Arc::new(FixedModeSource(SandboxExecMode::DirectAll)));

    assert_eq!(shell.effective_exec_mode(), SandboxExecMode::DirectAll);

    fs::remove_dir_all(&root).unwrap();
}

/// 直通档位下写类命令不再进沙箱（`should_sandbox` 分流契约）。
#[test]
fn direct_all_bypasses_sandbox_for_mutating_command() {
    assert!(!should_sandbox(SandboxExecMode::DirectAll, CommandRisk::Mutating));
    assert!(should_sandbox(SandboxExecMode::SandboxAll, CommandRisk::ReadOnly));
    assert!(should_sandbox(SandboxExecMode::Auto, CommandRisk::Mutating));
    assert!(!should_sandbox(SandboxExecMode::Auto, CommandRisk::ReadOnly));
}

// ---- 沙箱拒绝升级通道（fail-closed 升级 seam）----

use futures_util::future::BoxFuture;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// 拒绝型沙箱后端：`exec` 一律返回结构化拒绝（触发升级通道）。
struct DenyingSandbox;

impl SandboxManager for DenyingSandbox {
    fn transform(
        &self,
        req: SandboxTransformRequest,
    ) -> Result<SandboxExecRequest, SandboxTransformError> {
        Ok(SandboxExecRequest {
            program: req.program,
            args: req.args,
            cwd: req.cwd,
            env: req.env,
            sandbox: SandboxType::None,
        })
    }

    fn exec(
        &self,
        _req: SandboxTransformRequest,
        _mode: SandboxExecMode,
        _risk: CommandRisk,
    ) -> BoxFuture<'_, SandboxExecResult> {
        Box::pin(async { SandboxExecResult::denied("access-denied") })
    }

    fn sandbox_type(&self) -> SandboxType {
        SandboxType::None
    }
}

/// 宿主升级器替身：记录调用次数，回放预设决策。
struct StubEscalator {
    calls: AtomicUsize,
    allowed: AtomicBool,
}

impl StubEscalator {
    fn allow() -> Arc<Self> {
        Arc::new(Self { calls: AtomicUsize::new(0), allowed: AtomicBool::new(true) })
    }

    fn deny() -> Arc<Self> {
        Arc::new(Self { calls: AtomicUsize::new(0), allowed: AtomicBool::new(false) })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl SandboxEscalator for StubEscalator {
    fn escalate<'a>(
        &'a self,
        _req: &'a SandboxEscalationRequest,
    ) -> BoxFuture<'a, SandboxEscalationDecision> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let allowed = self.allowed.load(Ordering::SeqCst);
        Box::pin(async move {
            if allowed { SandboxEscalationDecision::AllowedOnce } else { SandboxEscalationDecision::Denied }
        })
    }
}

/// allowed-once：沙箱拒绝 → 升级审批放行 → 直通重放，`escalated: true`。
#[tokio::test]
async fn denied_escalation_allowed_replays_direct() {
    let root = tmp_root("escalate_allowed");
    fs::create_dir_all(&root).unwrap();
    let escalator = StubEscalator::allow();
    let shell = tool(&root, false)
        .with_sandbox(Arc::new(DenyingSandbox))
        .with_exec_mode(SandboxExecMode::SandboxAll)
        .with_escalator(escalator.clone());

    let result = run_simple(&shell, "echo ok").await;

    assert_eq!(escalator.calls(), 1, "escalator must be consulted exactly once");
    assert!(result.get("sandbox_denied").is_none(), "replay must bypass sandbox");
    assert_eq!(result["escalated"], serde_json::json!(true), "replay must be marked escalated");
    assert_eq!(result["exit_code"], serde_json::json!(0), "replay must run the command");

    fs::remove_dir_all(&root).unwrap();
}

/// 执行一条命令并返回结构化 details（绕过 `finalize` 的字符串包装）。
async fn run_simple(shell: &RunShell, command: &str) -> serde_json::Value {
    use ava_harness::tool::AgentTool;

    let call = ToolCall {
        id: "call-test".into(),
        name: String::new(),
        arguments: serde_json::json!({ "command": command }),
    };
    let update: ToolProgressFn = Arc::new(|_| {});
    let res = AgentTool::execute(shell, &call, &CancellationToken::new(), update)
        .await
        .expect("tool must not hard-fail");
    res.details
}

/// deny：沙箱拒绝 → 宿主拒绝 → fail-closed（拒绝原样回填）。
#[tokio::test]
async fn denied_escalation_denied_stays_fail_closed() {
    let root = tmp_root("escalate_denied");
    fs::create_dir_all(&root).unwrap();
    let escalator = StubEscalator::deny();
    let shell = tool(&root, false)
        .with_sandbox(Arc::new(DenyingSandbox))
        .with_exec_mode(SandboxExecMode::SandboxAll)
        .with_escalator(escalator.clone());

    let result = run_simple(&shell, "echo ok").await;

    assert_eq!(escalator.calls(), 1);
    assert_eq!(result["sandbox_denied"], serde_json::json!(true), "denied escalation must stay denied");
    assert!(result.get("escalated").is_none(), "denied escalation must not replay");

    fs::remove_dir_all(&root).unwrap();
}

// ---- exec 单元素命令契约（args[0] = 命令文本）----

use std::sync::Mutex;

/// 记录型沙箱后端：捕获 `exec` 收到的请求供契约断言，返回成功结果。
struct RecordingSandbox(Mutex<Vec<SandboxTransformRequest>>);

impl RecordingSandbox {
    fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }
}

impl SandboxManager for RecordingSandbox {
    fn transform(
        &self,
        req: SandboxTransformRequest,
    ) -> Result<SandboxExecRequest, SandboxTransformError> {
        Ok(SandboxExecRequest {
            program: req.program,
            args: req.args,
            cwd: req.cwd,
            env: req.env,
            sandbox: SandboxType::None,
        })
    }

    fn exec(
        &self,
        req: SandboxTransformRequest,
        _mode: SandboxExecMode,
        _risk: CommandRisk,
    ) -> BoxFuture<'_, SandboxExecResult> {
        self.0.lock().unwrap().push(req);
        Box::pin(async {
            SandboxExecResult {
                exit_code: 0,
                stdout: String::new(),
                stderr: String::new(),
                sandbox_denied: false,
                denial_reason: None,
                timed_out: false,
            }
        })
    }

    fn sandbox_type(&self) -> SandboxType {
        SandboxType::None
    }
}

/// exec 契约回归（agent 实测：bash 类命令沙箱内 7 连败）：调用方传给 `exec`
/// 的 args 必须是单元素命令文本，完整 argv（powershell -NoProfile -EncodedCommand
/// …）仅供 transform / 直通链路。修复前 argv 进入沙箱后 join 成
/// `powershell.exe -c "-NoProfile …"`，参数被当脚本执行、真实命令从未运行。
#[tokio::test]
async fn sandbox_exec_receives_single_element_command_contract() {
    let root = tmp_root("exec_contract");
    fs::create_dir_all(&root).unwrap();
    // Windows TEMP 可能解析为 8.3 短路径；Workspace::new 内部 canonicalize
    // 展开短名并剥离 verbatim 前缀，cwd 断言锚点须与其对齐（workspace_tests
    // 同款约定）。
    let root = crate::workspace::canonicalize_or(root);
    let sandbox = Arc::new(RecordingSandbox::new());
    let run_shell = tool(&root, false)
        .with_sandbox(sandbox.clone())
        .with_exec_mode(SandboxExecMode::SandboxAll);

    let result = run_simple(&run_shell, "Write-Output hi").await;

    assert_eq!(result["exit_code"], serde_json::json!(0), "exec 后端应正常返回");
    let recorded = sandbox.0.lock().unwrap();
    assert_eq!(recorded.len(), 1, "exec must be consulted exactly once");
    assert_eq!(
        recorded[0].args,
        vec!["Write-Output hi".to_string()],
        "exec args must follow the single-element command contract"
    );
    // 其余装配字段（program/cwd）仍应随请求保留。
    use crate::shell::shell;
    assert_eq!(recorded[0].program, shell());
    assert_eq!(recorded[0].cwd.as_deref(), Some(root.to_str().unwrap()));

    fs::remove_dir_all(&root).unwrap();
}
