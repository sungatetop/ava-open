//! ava-server 边车二进制入口。
//!
//! 启动 HTTP(REST) + WebSocket 服务，承载引擎与原生能力，并为 ava-app 薄壳提供
//! 完善计划各阶段的端点：健康检查、OpenAI 兼容 chat/completions、Provider 密钥校验、
//! 密钥存储、记忆、工作区信任、会话常驻授权、WS 订阅（Origin 门禁 + 限流）。
//!
//! 端点 handler 已按领域拆分到 `routes/` 子模块（见 `routes/mod.rs`），本文件仅
//! 负责：应用状态装配（`AppState` / `build_state`）与路由装配（`build_router`）。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tokio::sync::RwLock;

mod channels_dingtalk_register;
mod channels_feishu_register;
mod console_guard;
mod routes;

use routes::*;

use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use serde_json::{json, Value};

use ava_harness::tools::permission::Approver;
use ava_harness::tools::ports::{DirectoryRequester, PlanApprover, QuestionAsker};
use ava_harness::transcript::UserPartition;
use ava_server::a2a::ServerA2aHandler;
use ava_server::agents::AgentManager;
use ava_server::approval::SessionGrants;
use ava_server::auth::AuthService;
use ava_server::comfy_service::ComfyService;
use ava_server::creative::CreativeService;
use ava_server::group_chat::GroupChatService;
use ava_server::mcp::McpManager;
use ava_server::memory::MemoryService;
use ava_server::middleware::{a2a_auth, login_guard, origin_guard};
use ava_server::plugins::PluginManager;
use ava_server::providers::{model_or_group_key, ProviderRouter, ProviderStore};
use ava_server::quick_commands::QuickCommandManager;
use ava_server::secrets::SecretStore;
use ava_server::sessions::SessionService;
use ava_server::skills::SkillsManager;
use ava_server::tasks::{Scheduler, TaskManager};
use ava_server::trust::WorkspaceTrustStore;
use ava_server::tts_service::TtsService;
use ava_server::welcome::WelcomeService;
use ava_server::workspaces::WorkspaceService;
#[cfg(target_os = "macos")]
use ava_toolkit::set_platform_sandbox;
use ava_toolkit::ExpertAgentStore;

/// 应用共享状态。
struct AppState {
    router: Arc<Mutex<ProviderRouter>>,
    /// 统一供应商存储（模型引擎模块）：与创作服务共享，创作侧读写同一份 `providers`。
    providers: Arc<Mutex<ProviderStore>>,
    /// 模型记录存储（P1：models 表唯一权威；模型级 CRUD + 路由索引数据源）。
    models: Arc<ava_server::providers::ModelStore>,
    /// 密钥存储（`Arc` 供飞书扫码注册后台任务跨请求持有）。
    secrets: Arc<Mutex<SecretStore>>,
    /// 企业认证网关客户端（square 唯一账号权威源转发，内建 10 秒超时）。
    enterprise: ava_server::enterprise_auth::EnterpriseClient,
    memory: MemoryService,
    trust: Arc<Mutex<WorkspaceTrustStore>>,
    grants: Mutex<SessionGrants>,
    skills: Arc<SkillsManager>,
    mcp: Arc<McpManager>,
    creative: CreativeService,
    /// 欢迎页个性化卡片服务（LLM 生成 greeting + 快捷卡片）。
    welcome: Arc<WelcomeService>,
    browser: Arc<ava_server::browser_control::BrowserControlService>,
    /// 内置浏览器命令路由器（webview 由 ava-app 持有，server 经 WS 下发命令并等待结果）。
    browser_router: Arc<ava_server::browser_router::BrowserCommandRouter>,
    /// 终端服务（Canvas 终端标签）。
    terminal: Arc<ava_server::terminal::TerminalService>,
    /// Git 审查服务（Canvas 审查标签）。
    git: Arc<ava_server::git::GitService>,
    workspace_root: PathBuf,
    /// 数据根目录（`ava_harness::transcript::data_dir()`，供浏览器扩展包安装等模块落盘）。
    pub data_dir: PathBuf,
    /// 本实例监听端口（`AVA_SERVER_PORT`，默认 8765）：square 代理行 base_url
    /// 依赖（D11 `http://127.0.0.1:{port}/square-gw/v1`），登录注入写入用（A3）。
    server_port: u16,
    /// 当前激活工作空间路径（全局共享状态，持久化到 `data_dir/active_workspace.json`）。
    /// 由前端经 `PUT /v1/workspaces/active` 上报，供会话/渠道/团队等模块读取归属。
    active_workspace: Arc<RwLock<Option<String>>>,
    /// 会话服务（多会话 + 事件广播）。
    sessions: Arc<SessionService>,
    /// 多工作空间服务。
    workspaces: Arc<WorkspaceService>,
    /// 会话级 WS 审批器（供 `/v1/approvals/reply` 回填）。
    ws_approver: Arc<ava_server::approval::WsApprover>,
    /// 会话级 WS 提问回填器（供 `/v1/questions/answer` 回填 `AskUserQuestion` 回答）。
    question_asker: Arc<ava_server::approval::WsQuestionAsker>,
    /// 会话级 WS 目录授权回填器（供 `/v1/directory/reply` 回填 `RequestDirectory` 决策）。
    directory_requester: Arc<ava_server::approval::WsDirectoryRequester>,
    /// 会话级 WS 计划审批回填器（供 `/v1/plan/reply` 回填 `ProposePlan` 决策）。
    plan_approver: Arc<ava_server::approval::WsPlanApprover>,
    /// A2A 处理器（生成 AgentCard 并执行任务，Server 侧业务决策）。
    a2a_handler: Arc<ServerA2aHandler>,
    /// A2A v1.0 JSON-RPC 适配器（挂载到 `/a2a` 路由）。
    a2a_adapter: Arc<ava_a2a::JsonRpcAdapter>,
    /// 认证服务（M19 账号体系）。
    auth: Arc<AuthService>,
    /// 智能体广场管理。
    agents: Arc<AgentManager>,
    /// 快捷指令管理（用户自定义斜杠指令 + 提示词模板）。
    quick_commands: Arc<QuickCommandManager>,
    /// 智能体团队服务（面向用户的多智能体仿真）。
    agent_teams: Arc<ava_server::agent_team::AgentTeamService>,
    /// 智能体编排服务（可视化图编排 DAG 执行）。
    orchestration: Arc<ava_server::orchestration::OrchestrationService>,
    /// 工作流服务（脚本式确定性编排，与 orchestration 独立）。
    workflow: Arc<ava_server::workflow::WorkflowService>,
    /// 跨会话共享的扩展工具（creative/browser/memory/skill/worktree），供 ACP 装配。
    extra_tools: Vec<Arc<dyn ava_harness::tool::AgentTool>>,
    /// 自动化任务管理。
    tasks: Arc<TaskManager>,
    /// 插件管理。
    plugins: Arc<PluginManager>,
    /// Computer Use 开关配置。
    computer_use: ava_server::computer_use::ComputerUseSettings,
    /// CUA 每应用授权存储（ADR-003）。
    cua_consents: ava_server::cua_consent::CuaConsentStore,
    /// CUA 窗口实时预览管理器（ADR-015）：事件契约 + 捕获调度 + 生命周期巡检。
    cua_preview: Arc<ava_server::cua_preview::CuaPreviewManager>,
    /// STT（语音输入）服务（设置 / 模型管理 / 整段转写）。
    stt: Arc<ava_server::stt::SttService>,
    /// 通用客户端设置（权限与安全 / 开发环境）。
    app_settings: ava_server::app_settings::AppSettings,
    /// ComfyUI 连接服务（连接配置 / 工作流库 / 启用表 / 执行）。
    comfy: Arc<ComfyService>,
    /// TTS（语音合成）服务（设置 / 合成 / speak 工具）。
    tts: Arc<TtsService>,
    /// 外部聊天渠道服务（微信/钉钉/飞书）。
    channels: Arc<ava_server::channels::ChannelService>,
    /// 飞书扫码注册会话（OAuth Device Flow 状态机）。
    feishu_register: Arc<channels_feishu_register::FeishuRegisterSession>,
    /// 钉钉扫码注册会话（device-code 状态机）。
    dingtalk_register: Arc<channels_dingtalk_register::DingTalkRegisterSession>,
    /// 群聊服务（多实例同事群聊；square 未启用时为 None）。
    group_chat: Option<Arc<GroupChatService>>,
    /// 优雅退出信号发送端：`/v1/shutdown` 触发，`main` 中经 `with_graceful_shutdown` 消费。
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    /// 座位槽（P5）：常驻单例与座位级端点按此判定当前登录身份。
    seat: Arc<ava_server::seat::SeatSlot>,
    /// HTML 预览镜像 token（`/v1/files/serve/{token}/*` 路径段；启动期随机生成，
    /// 进程生命周期内不变）。`/v1/files/serve/*` 对 `Origin: null` 放行（沙箱
    /// iframe 预览），token 是唯一门禁：只有持 token 的本机前端能拼出合法 URL，
    /// 外部网页的沙箱 iframe 拿不到 token，无法借此读任意本机文件。
    serve_token: String,
    /// 记忆流水线（run 终态触发的后台提取/整合）：状态快照供
    /// `GET /v1/memory/status` 读取（UX 评审 P1-4，失败/跳过上浮）。
    memory_pipeline: Arc<ava_server::memory_pipeline::MemoryPipeline>,
}

type SharedState = Arc<AppState>;

#[tokio::main]
async fn main() {
    // rustls 0.23 进程级默认 CryptoProvider：依赖图中 ring 与 aws_lc_rs 并存时
    // rustls 无法自动选择，WS 客户端线程会在握手时 panic（crypto::mod.rs）。
    // 二进制入口统一安装 ring（失败说明已安装，忽略即可）。
    let _ = rustls::crypto::ring::default_provider().install_default();

    // 控制台中断事件守护：须尽早安装，避免启动期被外部 CTRL_C_EVENT 打死。
    console_guard::install();

    // 统一数据目录：与 ava-transcript / ava-cli 保持一致（AVA_HOME 或 ~/.ava-ai）。
    // 注意：此处不再使用独立的 AVA_DATA_DIR，避免 providers.json / secrets.json
    // 与 mcp.json / skills 目录（均经 ava_harness::transcript::data_dir() 解析）落点不一致。
    // 需先于遥测装配解析：telemetry 分节配置（app-settings.json + secrets.json）由其派生。
    let data_dir = ava_harness::transcript::data_dir();

    // 认证服务构造（启动登录态恢复）：必须先于遥测与 build_state 装配——两者
    // 会按活跃身份分区构造 DB 连接池（prewarm 在活跃分区落库）；若登录态尚未
    // 恢复，装配会把公共根当分区重建空壳文件（根目录脏残留、旧数据被空库
    // 遮蔽）。构造内部完成账号装载与启动恢复（migrate_legacy_users →
    // active_user → 旧布局公共层条目搬迁 → refresh_identity 重绑连接池）。
    // M19：仅依赖 data_dir，先于 sessions 构造以便 butler 提示词从个人中心读取
    // 活跃用户昵称作身份锚点。
    let auth = Arc::new(
        AuthService::new(&data_dir)
            .map_err(|e| eprintln!("auth init: {e}"))
            .unwrap_or_else(|_| {
                AuthService::new(&data_dir).unwrap_or_else(|e| panic!("auth init failed: {e}"))
            }),
    );

    // 启动期一次性迁移：旧哈希项目目录 / workspaces 表 id / skill-learning 锚定 id
    // → dsh 式可读键（幂等；必须先于 build_state 中任何 project_dir 消费者执行；
    // 在登录态恢复之后运行，分区由活跃身份显式传入而非进程级当前用户）。
    run_workspace_data_migration(&data_dir, &auth.active_partition());

    // 初始化统一遥测（tracing + 可选 OpenTelemetry OTLP 导出）。
    // 配置优先级：env 显式覆盖 > app-settings.json telemetry 分节（设置页）> 关闭。
    // 未配置 endpoint 时仅保留本地 fmt 日志（降级路径，零开销）。
    let _telemetry = ava_telemetry::init(ava_telemetry::Config::from_env_and_file(
        ava_server::app_settings::telemetry_config(&data_dir),
    ));

    let host = std::env::var("AVA_SERVER_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port: u16 = std::env::var("AVA_SERVER_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(8765);

    // 缺省工作空间统一落在数据目录隔离区（<AVA_HOME>/workspaces/default_workspace），
    // 避免使用服务进程启动目录（exe 资源目录/开发 cwd 不适合承载任务产物）。
    let workspace_root = std::env::var("AVA_WORKSPACE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| ava_server::sessions::default_workspace_in(&data_dir));
    // P0-3（UX 报告缺陷 ③）：默认工作区根目录启动即幂等落盘。目录不存在时
    // shell 会话 cwd 指向不存在路径，首条命令必报 os error 3。
    if let Err(err) = std::fs::create_dir_all(&workspace_root) {
        eprintln!(
            "[ava-server] 默认工作区目录创建失败 {}: {err}",
            workspace_root.display()
        );
    }

    // 把内嵌运行时归档目录（含 rg / node.zip / python.zip）前插到当前进程 PATH，
    // 使后续 RunShell / 终端 / 脚本工具按名字直接调用 `rg`。须在并发展开子进程前调用。
    ava_server::runtimes::prepend_search_path();

    // 平台沙箱后端装配：macOS 注入 Seatbelt 管理器（profile 纯字符串合成，
    // 非 macOS 下该依赖不编译）；Windows 走 toolkit 内置 restricted-token 默认后端。
    #[cfg(target_os = "macos")]
    set_platform_sandbox(std::sync::Arc::new(
        ava_macos_sandbox::manager::MacosSeatbeltSandboxManager,
    ));

    // AgentCard 通告地址与监听地址分离：监听可绑 127.0.0.1（本机安全），
    // 但卡片里的 endpoint 必须是对外可达地址，否则跨机器局域网无法回呼。
    // 优先级：AVA_A2A_ADVERTISE_HOST > 可对外 bind_host > 探测本机对外 IPv4。
    let advertise_host = {
        // 广场常部署在本机（回环），单靠它探测只会得到 127.0.0.1；
        // 故追加默认路由探测作为兜底。
        let square_probe = ava_server::app_settings::square_conn(&data_dir).map(|conn| {
            let url = conn.registry_url;
            let rest = url.split_once("://").map_or(url.as_str(), |(_, r)| r);
            let rest = rest.trim_end_matches('/');
            if rest.contains(':') {
                rest.to_string()
            } else {
                format!("{rest}:80")
            }
        });
        let mut probes: Vec<&str> = Vec::new();
        if let Some(probe) = square_probe.as_deref() {
            probes.push(probe);
        }
        probes.push("8.8.8.8:80");
        ava_server::utils::net::advertised_host(
            &host,
            std::env::var("AVA_A2A_ADVERTISE_HOST").ok().as_deref(),
            &probes,
        )
    };
    let a2a_endpoint = format!("http://{advertise_host}:{port}/a2a");
    if advertise_host != host {
        tracing::info!(bind = %host, advertise = %advertise_host, "A2A 通告地址与监听地址不同（跨机器可达）");
    }
    // 优雅退出信号：`/v1/shutdown` 触发发送端，`with_graceful_shutdown` 消费接收端。
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
    let state = build_state(
        data_dir.clone(),
        workspace_root.clone(),
        a2a_endpoint,
        Arc::clone(&auth),
        shutdown_tx,
        port,
    )
    .await;

    // 网络沙箱装配：按 app-settings 的 sandbox 分节（network_mode）启用本地代理 +
    // WFP 强制转发（restricted），或仅注入运行态配置供 shell 子进程读取。
    // 代理/WFP 仅在 Windows 上真实装配；其余平台仅注入配置（restricted 代理 env
    // 仍会注入 shell 子进程，但无 WFP 强制时仅对显式走代理的命令生效）。
    {
        let sandbox_cfg = state.app_settings.sandbox();
        let mode = sandbox_cfg
            .get("network_mode")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("none")
            .to_string();
        let blocked_domains: Vec<String> = sandbox_cfg
            .get("blocked_domains")
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        #[cfg(target_os = "windows")]
        let proxy_addr = {
            if mode == "restricted" {
                match setup_restricted_proxy(&blocked_domains).await {
                    Ok(addr) => Some(addr),
                    Err(e) => {
                        tracing::warn!(
                            "restricted network sandbox setup failed, fallback to none: {e}"
                        );
                        None
                    }
                }
            } else if mode == "isolated" {
                // isolated：WFP 全 block（禁网），无需代理。
                match setup_isolated_wfp().await {
                    Ok(n) => tracing::info!("isolated network sandbox: installed {n} WFP filters"),
                    Err(e) => tracing::warn!("isolated network sandbox setup failed: {e}"),
                }
                None
            } else {
                None
            }
        };

        #[cfg(not(target_os = "windows"))]
        let proxy_addr = None;

        ava_toolkit::set_network_proxy(ava_toolkit::NetworkProxyConfig {
            mode: mode.clone(),
            proxy_addr,
            blocked_domains,
        });
        if mode != "none" {
            tracing::info!(mode = %mode, "network sandbox config applied");
        }
    }

    // 沙箱执行模式装配：从 app-settings 的 sandbox 分节（exec_mode）读出后
    // 注入 toolkit 运行态，`RunShell::new` 缺省消费——命令是否统一在沙箱中执行
    // 的唯一控制点（auto=按风险分流 / sandboxed=统一沙箱内 / direct=统一沙箱外）。
    ava_toolkit::set_exec_mode(state.app_settings.sandbox_exec_mode());

    // 后台解压内嵌 Node.js / Python 运行时归档到 <data_dir>/runtimes（幂等）：不阻塞 HTTP 服务启动；系统提示词「runtimes」分节在
    // 安装就绪后下一轮构建自然生效。归档定位见 `runtimes::resolve_archive_dir`。
    {
        let runtime_data_dir = data_dir.clone();
        tokio::spawn(async move {
            ava_server::runtimes::ensure_installed(&runtime_data_dir).await;
        });
    }

    // ACP stdio 模式：以 `AVA_ACP_STDIO=1` 启动，走 ACP Agent 服务器而非 HTTP 服务。
    if std::env::var("AVA_ACP_STDIO")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
    {
        // stdio 兜底 Provider：env 派生的 OpenAI 兼容 Provider 注册进会话路由表
        // （models 含当前默认模型），保证外部集成模式不依赖 providers.json；
        // 默认模型已可解析时幂等跳过。
        // P2-d-3：不再静默回退硬编码模型——env 缺失即明确报错退出。
        let default_model = std::env::var("AVA_DEFAULT_MODEL").unwrap_or_else(|_| {
            eprintln!("acp stdio: 未设置 AVA_DEFAULT_MODEL，无法确定默认模型；请显式配置后重试");
            std::process::exit(1);
        });
        let base_url = std::env::var("AVA_ACP_BASE_URL")
            .unwrap_or_else(|_| "http://127.0.0.1/v1".to_string());
        let api_key = std::env::var("AVA_ACP_API_KEY").unwrap_or_default();
        state.sessions.register_fallback_provider(
            "acp-stdio",
            base_url,
            (!api_key.is_empty()).then_some(api_key),
        );
        let ctx = ava_server::acp::AcpContext::new(
            Arc::clone(&state.sessions),
            workspace_root,
            data_dir,
            Arc::clone(&state.seat),
            default_model,
            state.extra_tools.clone(),
        );
        match ava_server::acp::serve_stdio(ctx).await {
            Ok(()) => return,
            Err(e) => {
                eprintln!("acp stdio error: {e}");
                std::process::exit(1);
            }
        }
    }

    // 消息通知中心（P4）：登录身份变化 → square notify.user.{uid} 订阅维护
    // （企业会话建立订阅 / 登出或切换移除；重启恢复的会话由 watch 初值覆盖）。
    if let Some(group_chat) = state.group_chat.as_ref() {
        ava_server::notifications::spawn_topic_watcher(
            Arc::clone(&state.auth),
            group_chat.bus().clone(),
        );
    }

    // 启动自动化调度器（后台 tick 触发到期任务）。
    {
        let scheduler = Scheduler::new(
            Arc::clone(&state.tasks),
            Arc::clone(&state.sessions),
            state.channels.event_sender(),
            Arc::clone(&state.seat),
        );
        tokio::spawn(async move {
            scheduler.start().await;
        });
    }

    // 浏览器控制：ava-daemon 无条件随 ava-server 启动（`browser.enabled` 开关仅
    // 门禁 Agent 工具调用）。失败仅告警不阻塞启动（工具调用时会按需重拉）。
    {
        let browser = Arc::clone(&state.browser);
        tokio::spawn(async move {
            match browser.start().await {
                Ok(pid) => tracing::info!("browser control: daemon auto-started pid={pid}"),
                Err(e) => tracing::warn!("browser control: daemon auto-start failed: {e}"),
            }
        });
    }

    let app = build_router(state);
    // 通告地址对外可达时，监听必须覆盖对外网卡（否则远端能解析到地址却连不上）。
    // 绑 `0.0.0.0` 而非具体 IP：多网卡 / DHCP 变更时仍可服务。
    let bind_host = if ava_server::utils::net::is_local_only(&advertise_host) {
        host.clone()
    } else {
        "0.0.0.0".to_string()
    };
    let addr: SocketAddr = format!("{bind_host}:{port}")
        .parse()
        .unwrap_or_else(|e| panic!("invalid addr: {e}"));

    println!("ava-server listening on http://{addr}");
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .unwrap_or_else(|e| panic!("bind failed: {e}"));
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            // `/v1/shutdown`（或外部信号）触发后进入优雅退出；等待当前请求处理完成。
            let _ = shutdown_rx.changed().await;
            println!("ava-server graceful shutdown triggered");
        })
        .await
        .unwrap_or_else(|e| panic!("server error: {e}"));
}

/// 构造应用状态（加载各存储）。
async fn build_state(
    data_dir: PathBuf,
    workspace_root: PathBuf,
    a2a_endpoint: String,
    auth: Arc<AuthService>,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    server_port: u16,
) -> SharedState {
    // 装配期分区：按已恢复的登录态显式构造（未登录 → 公共根），替代进程级
    // `from_current`；登录/切号后由身份切换回调与请求期座位解析跟随。
    let startup_partition = auth.active_partition();
    let mut secrets =
        SecretStore::new(&data_dir).unwrap_or_else(|e| panic!("secret store init failed: {e}"));
    // A2：创作供应商密钥迁移与统一复用。
    // 旧版创作供应商密钥存于 `creative_provider:{name}`，现统一收敛到 `provider:{name}`
    // （与聊天供应商共用同一 secrets.json）。迁移幂等：把旧的 `creative_provider:{name}`
    // 在 `provider:{name}` 缺失时复制过去，然后删除旧 key。
    {
        // 装配期沿用已恢复的登录态分区（未登录时即公共根）。
        let partition = &startup_partition;
        let legacy: Vec<String> = secrets
            .keys_in(partition)
            .into_iter()
            .filter(|k| k.starts_with("creative_provider:"))
            .collect();
        for old_key in legacy {
            let name = old_key.trim_start_matches("creative_provider:");
            let new_key = format!("provider:{name}");
            if secrets.get_in(partition, &new_key).is_none() {
                if let Some(v) = secrets.get_in(partition, &old_key) {
                    if let Err(e) = secrets.set_in(partition, &new_key, &v) {
                        eprintln!("migrate creative secret {old_key} -> {new_key} failed: {e}");
                        continue;
                    }
                }
            }
            if let Err(e) = secrets.remove_in(partition, &old_key) {
                eprintln!("remove legacy creative secret {old_key} failed: {e}");
            }
        }
    }
    // P1-b：内置供应商种子（幂等 upsert；v14 后 bootstrap 仅剩种子职责）。
    // 须先于 ProviderStore::load：种子先行。square 行以实际端口写入（D11）。
    ava_server::providers::bootstrap::bootstrap(&data_dir, server_port);

    // 密钥存储以 Arc 共享：AppState 各 handler、模型记录存储与飞书扫码注册后台任务同持一份。
    let secrets = Arc::new(Mutex::new(secrets));
    // 模型记录存储（models 表唯一权威）：路由索引（P1-b）与创作域（P1-f）共用。
    let models_store = Arc::new(ava_server::providers::ModelStore::load(
        &data_dir,
        Arc::clone(&secrets),
    ));

    let memory = MemoryService::new();
    let trust = Arc::new(Mutex::new(
        WorkspaceTrustStore::new(&data_dir).unwrap_or_else(|e| panic!("trust init failed: {e}")),
    ));

    // Provider 行持久化存储（可维护常量表：base_url / 默认模型设置）。
    // 路由索引由 models 表唯一权威构建（main.rs:920 rebuild_models_index）。
    let providers = Arc::new(Mutex::new(ProviderStore::load(&data_dir)));
    let router = Arc::new(Mutex::new(ProviderRouter::new()));
    let router_arc = Arc::clone(&router);
    // P2-a：默认模型装配期兜底 = 策略表 conversation（v13 迁移已从旧 settings 键
    // 播种）→ env `AVA_DEFAULT_MODEL`；P2-d-3 起移除硬编码最后防线——全空时置空串，
    // 发送入口显式报「未配置对话模型」，启动本身不受影响（设置页可先配置模型）。
    let default_model = {
        models_store
            .policy_get(&startup_partition, "conversation")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| std::env::var("AVA_DEFAULT_MODEL").unwrap_or_default())
    };
    if default_model.is_empty() {
        tracing::warn!(
            "未配置默认对话模型：策略表 conversation 与 AVA_DEFAULT_MODEL 均为空，\
             发送消息前请在 设置 → 模型引擎 中配置"
        );
    }
    tracing::info!(default_model = %default_model, "build_state: 默认模型已解析");

    // 座位槽（P5）：登录成功后绑定；常驻单例组件显式读座位，不读进程级当前用户。
    // 提前到各请求期服务装配之前创建，供其按座位解析分区（未登录回退公共根）。
    let seat_slot = ava_server::seat::SeatSlot::new();
    // 欢迎页个性化卡片服务（复用统一 Provider 路由与默认模型）。
    let welcome = Arc::new(WelcomeService::new(
        Arc::clone(&router_arc),
        default_model.clone(),
    ));

    // 记忆两阶段流水线（Phase-1 提取 / Phase-2 整合）：run 终态后台 spawn
    // fork-agent，复用统一 Provider 路由与默认模型；记忆库按会话 workspace
    // 解析（M3 per-workspace）。
    let memory_pipeline = Arc::new(ava_server::memory_pipeline::MemoryPipeline::new(
        Arc::clone(&router_arc),
        Arc::clone(&models_store),
    ));

    // 构造 A2A v1.0 装配（跨实例协作 Server 侧）：
    // ServerA2aHandler（协议编排，立即返回 Working）→ AvaAgentExecutor（业务执行，
    // 经 SessionService 驱动主 agent 并桥接增量事件）→ JsonRpcAdapter（挂载 /a2a，
    // 托管任务存储/流式/生命周期）。
    // 需在 `sessions` 创建之后构造（handler 依赖 SessionService）。

    // 技能管理（会话工具与路由共享同一实例：插件技能目录同步须同时作用于两边）。
    let skills = Arc::new(SkillsManager::new(&data_dir, &workspace_root));
    // 激活工作区同步：active_workspace.json 持久化了上次激活的工作区，project
    // scope 技能须跟随激活工作区落盘/发现，否则导入的技能会写到边车 cwd 下
    // `.ava/skills`，前端按激活工作区扫描时不可见（bug：上传 skill 未生效）。
    if let Some(ws) = std::fs::read_to_string(data_dir.join("active_workspace.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Option<String>>(&s).ok())
        .flatten()
    {
        skills.set_workspace(std::path::Path::new(&ws));
    }
    let mcp = Arc::new(McpManager::new(&workspace_root, true));
    let creative = CreativeService::new(
        &data_dir,
        Arc::clone(&seat_slot),
        &workspace_root,
        Arc::clone(&providers),
        Arc::clone(&models_store),
    );
    // 通用客户端设置（browser / skillLearning 等分节）；须在 browser 服务前创建以便注入开关。
    let app_settings =
        ava_server::app_settings::AppSettings::new(&data_dir, Arc::clone(&seat_slot));
    let browser = Arc::new(
        ava_server::browser_control::BrowserControlService::new(
            // UX D7：daemon 端口按本实例端口派生，多实例不再固定抢占 19826。
            ava_server::browser_control::daemon_port_for(server_port),
        )
        .with_token(ava_server::browser_control::load_or_create_daemon_token(
            // 装配期沿用已恢复的登录态分区（daemon token 与旧进程一致，
            // 未登录时即公共根）。
            &startup_partition,
            &mut secrets
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        ))
        .with_settings(app_settings.clone()),
    );

    // 内置浏览器命令路由器：webview 由 ava-app 持有，server 经 WS 广播下发命令并等待结果。
    // sessions 在其后创建，故用 OnceLock 延迟注入（工具注册时只需 Arc 句柄）。
    let sessions_holder: Arc<std::sync::OnceLock<Arc<SessionService>>> =
        Arc::new(std::sync::OnceLock::new());
    let sessions_for_browser = Arc::clone(&sessions_holder);
    let browser_router = Arc::new(ava_server::browser_router::BrowserCommandRouter::new(
        Arc::new(move |dispatch| {
            let sessions = Arc::clone(&sessions_for_browser);
            Box::pin(async move {
                match sessions.get() {
                    Some(svc) => svc.dispatch_browser_all(dispatch).await,
                    None => false,
                }
            })
        }),
    ));

    // 渠道服务：装配 ChannelManager / ChannelBus，依据配置 + 密钥重建适配器。
    // 会话服务在其后创建，故 attach_sessions 延迟到会话就绪后调用（见下方）。
    // ChannelSendTool 需在此构造，故 channels 提前创建。
    //
    // 当前激活工作空间为全局共享状态：先在此加载 active_workspace.json 得到共享
    // `Arc<RwLock>`，同时注入 channels（供入站会话归属读取）与 AppState（供
    // `state.active_workspace()` 读取），保证状态唯一、语义归属 AppState。
    let active_workspace = Arc::new(RwLock::new(
        std::fs::read_to_string(data_dir.join("active_workspace.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Option<String>>(&s).ok())
            .flatten(),
    ));
    let channels = Arc::new(ava_server::channels::ChannelService::new(
        &data_dir,
        Arc::clone(&active_workspace),
        Arc::clone(&seat_slot),
    ));

    // 引擎共享组件：工具注册表 / 权限引擎 / 审批器（会话与 ACP 复用同一套）。
    //
    // 注意：创作（creative）工具不在 sessions_extra_tools 中预构建。
    // 它们在 SessionService::build_registry 中按会话 workspace_path 重新构建，
    // 使生成结果保存到 <workspace>/assets/generated 而非边车启动时的全局目录。
    // 全局 creative tools（含默认 assets_dir）仅保留在 extra_tools_shared，供 ACP 使用。
    //
    // MCP 工具：
    // - 仅注入主会话 extra_tools → 进入 `builtin_registry` 的主注册表；
    // - 子智能体注册表 `registry_for_sub`（见 SessionService::build_registry）完全不包含，
    //   避免越权访问远程 MCP 能力。
    // - 连接/工具获取失败仅记录告警，不阻塞启动（MCP 工具仅从 enabled 配置构建，
    //   依赖 MCPToolProvider::build 内部的容错）。
    let creative_tools_global: Vec<Arc<dyn ava_harness::tool::AgentTool>> =
        ava_server::creative_tools::CreativeTools::new(creative.manager()).tools();
    // 本实例唯一 ID（广场工具以 author_id 标识身份）。
    let instance_id = ava_server::instance_id::load_or_create_instance_id(&data_dir);
    // 插件管理（会话 mention 注入插件上下文 + Agent 自主安装工具）。
    let plugins =
        Arc::new(PluginManager::new(&data_dir, &workspace_root).with_seat(Arc::clone(&seat_slot)));
    // 原生扩展工具（T3/T4 原生化：browser + memory + skills + computer + square/A2A），
    // 会话路径与 ACP 路径均直接以 `Arc<dyn AgentTool>` 注入（G8 形态，
    // extra_tools_shared 共享原生 Arc）。
    let mut sessions_extra_native: Vec<Arc<dyn ava_harness::tool::AgentTool>> = Vec::new();
    // 浏览器控制工具（BrowserControl*：控制用户真实浏览器 + 扩展桥）。
    sessions_extra_native.extend(
        ava_server::browser_control_tools::BrowserControlTools::new(Arc::clone(&browser)).tools(),
    );
    // 内置浏览器工具（BuiltinBrowser*：应用内嵌 webview，经 BrowserCommandRouter 下发命令）。
    sessions_extra_native.extend(
        ava_server::builtin_browser_tools::BuiltinBrowserTools::new(Arc::clone(&browser_router))
            .tools(),
    );
    // WebSearch（基于内置浏览器的真实环境搜索，同 BrowserCommandRouter 链路，T4b 原生化）。
    sessions_extra_native.push(Arc::new(ava_server::web_search_tool::WebSearchTool::new(
        Arc::clone(&browser_router),
        Arc::clone(&seat_slot),
        data_dir.clone(),
    )));
    // 记忆工具（SaveMemory / RecallMemory）改由 build_run_handle 按会话 workspace
    // 注入（M3 per-workspace，见 sessions/handle_assembly.rs），不再全局注册。
    // 技能工具（Skill）——host 传 None：fork 技能降级报错，inline 技能可用。
    // allowed 门控实时咨询启停状态：禁用即不可调用（allow_gate 内部读 skills-settings.json）。
    sessions_extra_native.extend(ava_harness::skills::skill_tools(
        skills.loader(),
        skills.allow_gate(),
        None,
    ));
    // Computer Use 开关配置（默认关闭）：须先于工具装配构造——`computer` 原子工具
    // 的注册跟随 `enabled`，键鼠门控实时读取 `system_input_enabled`（ADR-002）。
    let computer_use =
        ava_server::computer_use::ComputerUseSettings::new(&data_dir, Arc::clone(&seat_slot));
    // 每应用授权存储（ADR-003）：语义通道的 deny 硬拒绝依据它；审批免批接入见 P3b。
    let cua_consents =
        ava_server::cua_consent::CuaConsentStore::new(&data_dir, Arc::clone(&seat_slot));
    // CUA 窗口实时预览管理器（ADR-015）：事件经 `/ws/events` 全局通道广播
    // （`cua_preview_*`），开关实时读取 `preview_enabled`（D9，默认 true）；
    // 访问钩子注入 `computer` 工具（窗口定向操作成功后上报）。
    let cua_preview = Arc::new(ava_server::cua_preview::CuaPreviewManager::new(
        channels.event_sender(),
        Arc::new({
            let computer_use = computer_use.clone();
            move || computer_use.preview_enabled()
        }),
    ));
    // 生命周期巡检循环（空闲/倒计时到期 + 开关联动停止）。
    {
        let cua_preview = Arc::clone(&cua_preview);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(ava_server::cua_preview::TICK_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                cua_preview.tick();
            }
        });
    }
    // Computer Use 原子工具（截屏 + 键鼠控制）+ 语义化桌面操作（Windows UIA，T4c 原生化）。
    // `enabled=false` 时不注册 `computer`；`ui_toolset` 语义通道不受该开关限制（ADR-002 D4/D5）。
    // 每应用授权门同时接入后台输入路由（键鼠 action 携带窗口目标时 deny 短路，ADR-008 D6）。
    // 访问钩子驱动实时预览订阅（ADR-008 D7 / ADR-015 D4）。
    if computer_use.enabled() {
        let gate_settings = computer_use.clone();
        sessions_extra_native.extend(ava_computer::computer_tools(
            Arc::new(move || {
                gate_settings.system_input_enabled()
            }),
            Some(cua_consents.gate()),
            Some(cua_preview.access_hook()),
        ));
    }
    // 语义化桌面工具集与其审批目标识别器（ADR-018：应用级托管的身份反查入口）。
    let (ui_tools, cua_targets) = ava_computer::ui_toolset(cua_consents.gate());
    sessions_extra_native.extend(ui_tools);
    // 广场（ava_square）协作工具（T4c 原生化）：发现实例 / 论坛 / 资源。
    // 以本实例身份（instance_id）作为 author_id；registry_url 从 app_settings 的
    // square 分节读取（缺省时跳过装配，避免无广场地址时暴露不可用工具）。
    if let Some(registry_url) = ava_server::app_settings::square_registry_url(&data_dir) {
        // 用户配置的实例展示信息（名称/描述/来源），作为广场 author / 卡片来源。
        let profile = ava_server::app_settings::instance_profile(&data_dir);
        // 广场注册令牌（env > settings > 固定默认值，与广场侧同源）：注册与心跳必带。
        let agent_token = ava_server::app_settings::square_agent_token(&data_dir);
        let square_client =
            ava_toolkit::SquareClient::new(registry_url.clone(), agent_token.clone());
        // Square 技能与论坛工具（SquareSkill*/SquareForum* 七件套，方案
        // docs/ava-square/solutions/square-skill-agent-tools-impl-plan.md）：
        // 免审批 + deferred（不在 core 名单即自动进延迟池）。检索/详情/文件/
        // 安装无需登录（已审包匿名可下载）；发布/发帖运行时从密钥库取
        // square JWT，作者身份挂靠当前登录 square 用户（Q1 决策）。
        match ava_server::square_skill_client::SquareSkillClient::new(registry_url.clone()) {
            Ok(client) => sessions_extra_native.extend(
                ava_server::square_agent_tools::SquareAgentTools::new(
                    ava_server::square_agent_tools::SquareToolDeps {
                        client,
                        secrets: Arc::clone(&secrets),
                        skills: Arc::clone(&skills),
                        registry_url: registry_url.clone(),
                        zip_password: ava_server::app_settings::square_zip_password(&data_dir),
                        seat: Arc::clone(&seat_slot),
                        data_dir: data_dir.clone(),
                    },
                )
                .tools(),
            ),
            Err(e) => tracing::warn!("square 技能工具装配失败: {e}"),
        }
        sessions_extra_native.extend(
            ava_toolkit::A2aSquareTools::new(
                registry_url,
                agent_token,
                instance_id.clone(),
                profile.name.clone(),
            )
            .tools(),
        );
        // A2aSendMessage：按 instance_id 经广场解析目标实例并委派任务（发现→委派闭环）。
        // 出站令牌：AVA_A2A_TOKEN 共享令牌模式（与对端入站校验对称，未配置则不带头）。
        let a2a_client = ava_a2a::A2aClient::new(
            std::env::var("AVA_A2A_TOKEN")
                .ok()
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty()),
        );
        sessions_extra_native.push(Arc::new(
            ava_toolkit::A2aSendMessageTool::new(
                a2a_client,
                Arc::new(std::collections::HashMap::new()),
            )
            .with_square(square_client)
            // 发送侧身份：metadata.sender = {instance_id, name}，对端注入来源标记。
            .with_identity((instance_id.clone(), profile.name)),
        ));
    }
    // worktree 工具（EnterWorktree / ExitWorktree，T4c 原生化）。
    if ava_server::utils::http::worktree_mode_enabled() {
        let worktree = Arc::new(ava_worktree::WorktreeManager::new(workspace_root.clone()));
        sessions_extra_native.extend(ava_toolkit::worktree_tools::worktree_tools(worktree));
    }
    // 渠道出站发送工具（ChannelSend）：Agent 主动向接入渠道推送消息。
    sessions_extra_native.push(Arc::new(ava_server::channel_tools::ChannelSendTool::new(
        Arc::clone(&channels) as Arc<dyn ava_channel::router::ChannelSink>,
    )));
    // 插件自主安装工具（ListAvailablePlugins / InstallPlugin）：Agent 在对话中
    // 完成「发现 → 请求安装」闭环；InstallPlugin 需用户审批（requires_approval）。
    sessions_extra_native.push(Arc::new(
        ava_server::plugins::tools::ListAvailablePluginsTool::new(Arc::clone(&plugins)),
    ));
    sessions_extra_native.push(Arc::new(
        ava_server::plugins::tools::InstallPluginTool::new(
            Arc::clone(&plugins),
            Arc::clone(&skills),
        ),
    ));
    // MCP 管理工具（ListMcpServers / SetMcpServerEnabled / AddMcpServer）：Agent 在
    // 对话中完成「发现 → 审批 → 启停/添加」闭环；启停与添加需用户审批。
    sessions_extra_native.push(Arc::new(ava_server::mcp_tools::ListMcpServersTool::new(
        Arc::clone(&mcp),
    )));
    sessions_extra_native.push(Arc::new(
        ava_server::mcp_tools::SetMcpServerEnabledTool::new(Arc::clone(&mcp)),
    ));
    sessions_extra_native.push(Arc::new(ava_server::mcp_tools::AddMcpServerTool::new(
        Arc::clone(&mcp),
    )));
    // 预共享扩展工具（供 AppState 持有，ACP 装配复用）——包含全局 creative tools，
    // 因为 ACP 无会话工作空间概念，使用启动时的全局目录即可。
    // 会话路径（SessionService）与 ACP 路径均持原生 Arc 共享形态。
    let extra_tools_shared: Vec<Arc<dyn ava_harness::tool::AgentTool>> = creative_tools_global
        .iter()
        .chain(sessions_extra_native.iter())
        .cloned()
        .collect();
    // 会话级 WS 审批器：引擎审批请求经前端审批卡片回填（`POST /v1/approvals/reply`）。
    // 注入每应用授权查询（ADR-003 D7）：已授权应用的语义操作直接免批。
    // 注入目标识别器（ADR-018 D2）：`ref` / 窗口标题同样能反查出应用身份。
    let ws_approver = Arc::new(
        ava_server::approval::WsApprover::new()
            .with_app_consent(cua_consents.gate())
            .with_cua_targets(cua_targets.clone()),
    );
    let approver: Arc<dyn Approver> = Arc::clone(&ws_approver) as Arc<dyn Approver>;
    // 会话级 WS 提问回填器：引擎 `AskUserQuestion` 回答经前端提问卡片回填（`POST /v1/questions/answer`）。
    let question_asker = Arc::new(ava_server::approval::WsQuestionAsker::new());
    // 会话级 WS 目录授权回填器：引擎 `RequestDirectory` 决策经前端授权卡片回填（`POST /v1/directory/reply`）。
    let directory_requester = Arc::new(ava_server::approval::WsDirectoryRequester::new());
    // 会话级 WS 计划审批回填器：引擎 `ProposePlan` 决策经前端计划卡片回填（`POST /v1/plan/reply`）。
    let plan_approver = Arc::new(ava_server::approval::WsPlanApprover::new());

    // 智能体广场管理（也是广场专家工具 `ExpertAgentStore` 端口实现）。
    let agents = Arc::new(AgentManager::new(&data_dir).with_seat(Arc::clone(&seat_slot)));
    // 快捷指令（用户自定义斜杠指令 + 提示词模板），首次启动 seed 内置模板。
    let quick_commands =
        Arc::new(QuickCommandManager::new(&data_dir).with_seat(Arc::clone(&seat_slot)));
    // 插件技能目录并入技能扫描范围：启用插件的 `skills/` 即技能来源（进入技能
    // 目录分节与 Skill 工具，受启停门控）。启停/安装/卸载端点同样同步（见
    // routes/tasks.rs）。
    skills.set_plugin_dirs(plugins.enabled_plugin_skill_dirs());

    // skill-learning 自动学习装配：启用且 backend=llm 时注册 LLM 分析后端（heuristic
    // 路径由适配器直接调用，无需注册）。LLM 后端复用默认模型 Provider，失败熔断自动
    // 降级（见 skill_learning.rs）。
    let mut skill_learning =
        ava_server::skill_learning::SkillLearningSettings::new(app_settings.clone());
    {
        let sl = app_settings.skill_learning();
        let enabled = sl
            .get("enabled")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let backend = sl
            .get("backend")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("heuristic");
        if enabled && backend == "llm" {
            let provider = router_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .resolve_arc(&default_model);
            match provider {
                Some(provider) => {
                    ava_skill_learning::register_observer_backend(Box::new(
                        ava_skill_learning::llm_backend::LlmObserverBackend::new(
                            provider,
                            default_model.clone(),
                        ),
                    ));
                    let _ = ava_skill_learning::set_active_observer_backend("llm");
                    skill_learning = skill_learning.with_llm_backend();
                }
                None => {
                    tracing::warn!(
                        "skill-learning: backend=llm 但默认模型 Provider 未配置，回退 heuristic"
                    );
                }
            }
        }
    }

    // 技能目录提供者（渐进式披露）：实时组合目录扫描与
    // 启停门控（禁用技能不进目录，与 Skill 工具的 allow_gate 同一实时语义），供会话
    // 系统提示词注入技能目录分节（name + description，带预算截断）。
    let skill_catalog: Arc<dyn Fn() -> Option<String> + Send + Sync> = {
        let loader = skills.loader();
        let gate = skills.allow_gate();
        // 广场已接入时在技能目录尾部追加「技能广场与论坛」引导段（方案 §3.2）：
        // 提示七件套工具闭环 + 求助/分享模板 + 发布约束（URL 披露 {base}/SKILL.md）。
        let square_section = ava_server::app_settings::square_registry_url(&data_dir)
            .map(|url| ava_server::square_agent_tools::square_prompt_section(&url));
        Arc::new(move || {
            let entries = loader.lock().ok()?.catalog();
            let allowed = gate.as_ref().map(|g| g());
            let mut text = ava_harness::skills::skill_catalog_text(&entries, allowed.as_ref());
            if let Some(section) = &square_section {
                text.push_str("\n\n");
                text.push_str(section);
            }
            (!text.is_empty()).then_some(text)
        })
    };

    // 技能 frontmatter hooks 提供者：实时聚合已启用技能的 `hooks:` 块（禁用即不生效），
    // 供会话钩子执行器合并（见 SessionService::hook_runner_for）。
    let skill_hooks = {
        let skills = Arc::clone(&skills);
        Arc::new(move || skills.hooks_config())
            as Arc<dyn Fn() -> ava_harness::hooks::HooksConfig + Send + Sync>
    };

    // skill search 主动发现装配（P2 / D-H）：默认开（skillLearning.skill_search_enabled），
    // env AVA_SKILL_SEARCH_ENABLE/DISABLE 覆盖；每会话经 for_session 消费。
    let skill_search = ava_server::skill_search::SkillSearchSettings::new(
        app_settings.clone(),
        skills.loader(),
        skills.allow_gate(),
    );

    // 会话扩展工具：原生 Arc 形态直接注入（G8）。
    let session_extra_tools: Vec<Arc<dyn ava_harness::tool::AgentTool>> = sessions_extra_native;

    // 记忆检索注入（M2/M3）：装配期按会话 workspace 解析 per-workspace 库，把
    // MEMORY.md 索引注入系统提示词（零轮次被动召回，详细内容按需 ReadMemory）。
    // AVA_MEMORY_INJECTION=off 关闭；限额经 AVA_MEMORY_INJECTION_MAX_ENTRIES /
    // _MAX_BYTES 覆盖（缺省 30 条 / 4 KiB）。
    let memory_injection = if ava_server::assembly::memory_injection_enabled() {
        Some(ava_server::assembly::MemoryInjection {
            data_dir: data_dir.clone(),
            limits: ava_server::assembly::MemoryInjectionLimits::from_env(),
        })
    } else {
        None
    };

    // 认证服务与启动期一次性迁移已在 main 完成（登录态恢复必须先于任何 DB 池
    // / 密钥存储装配，避免未登录构造把公共根当分区重建空壳文件；一次性迁移
    // 随后运行，保证池与目录搬迁落在当前分区），此处复用传入实例。

    let sessions = Arc::new(
        SessionService::new(
            data_dir.clone(),
            Arc::clone(&seat_slot),
            &startup_partition,
            workspace_root.clone(),
            Arc::clone(&router_arc),
            session_extra_tools,
            Some(creative.manager()),
            Arc::clone(&approver),
            Arc::clone(&question_asker) as Arc<dyn QuestionAsker>,
            Arc::clone(&directory_requester) as Arc<dyn DirectoryRequester>,
            Arc::clone(&plan_approver) as Arc<dyn PlanApprover>,
            default_model.clone(),
            Arc::clone(&agents) as Arc<dyn ExpertAgentStore>,
            Arc::clone(&mcp),
            Arc::clone(&plugins),
            Some(skill_catalog),
            Some(skill_learning),
            Arc::clone(&trust),
        )
        .with_skill_hooks(skill_hooks)
        .with_skill_search(skill_search)
        .with_memory(memory.clone())
        .with_memory_injection(memory_injection)
        .with_app_settings(app_settings.clone())
        .with_model_store(Arc::clone(&models_store))
        .with_auth(Arc::clone(&auth))
        .with_cua_targets(cua_targets),
    );
    // CUA 预览回合结束倒计时（ADR-008 D6 / ADR-015）：挂接 RunEnd 观察者扇出
    // （与 butler 结算回灌共存），任一会话回合结束全体预览进入 10s 倒计时。
    {
        let cua_preview = Arc::clone(&cua_preview);
        sessions.attach_run_end_observer(Arc::new(move |_session_id, event| {
            if matches!(event, ava_server::session_run::SessionEvent::RunEnd { .. }) {
                cua_preview.on_turn_end();
            }
        }));
    }
    let workspaces = Arc::new(WorkspaceService::new(&data_dir));
    // P0-3 历史兜底：早期版本注册工作空间不落盘建目录，启动期幂等补建缺失目录。
    // 启动期沿用已恢复的登录态分区（未登录时即公共根）。
    workspaces.ensure_dirs(&startup_partition);

    // 团队数据迁移：旧版按 `<data>/projects/<project-dir>/teams/` 存放，统一并入
    // `<data>/teams/`（幂等）。团队工作空间 `<ws>/.teams/<teamId>/` 不搬迁，
    // 归属按候选工作区（workspaces 表 + 激活工作区 + 缺省工作区）回填。
    {
        let mut candidates: Vec<PathBuf> = workspaces
            .list(&startup_partition)
            .into_iter()
            .map(|w| PathBuf::from(w.path))
            .collect();
        candidates.push(workspace_root.clone());
        if let Some(active) = active_workspace.read().await.clone() {
            candidates.push(PathBuf::from(active));
        }
        candidates.sort();
        candidates.dedup();
        match ava_server::agent_team::migrate::migrate_legacy_teams(&data_dir, &candidates) {
            Ok(0) => {}
            Ok(n) => tracing::info!("团队数据迁移完成：并入全局数据目录 {n} 个团队"),
            Err(e) => tracing::warn!("团队数据迁移失败: {e}"),
        }
    }

    // 团队数据分区收编（ADR-008）：全局 `<data>/teams/` → `<data>/users/<uid>/teams/`。
    // 归属判定：team.json 的 owner_uid → workspace_path 命中某用户注册工作区 →
    // fallback owner（最早创建的 admin 账号，无 admin 取最早创建账号）。幂等（标记
    // 文件防重跑），迁移前自动备份全局目录。
    {
        let mut owners: Vec<(String, Vec<PathBuf>)> = Vec::new();
        for partition in ava_harness::transcript::UserPartition::list_partitions(&data_dir) {
            let Some(uid) = partition.uid() else {
                continue;
            };
            let paths: Vec<PathBuf> = workspaces
                .list(&partition)
                .into_iter()
                .map(|w| PathBuf::from(w.path))
                .collect();
            if !paths.is_empty() {
                owners.push((uid.to_string(), paths));
            }
        }
        let fallback = ava_server::auth::earliest_owner_uid(&data_dir);
        match ava_server::agent_team::migrate::migrate_teams_to_partitions(
            &data_dir,
            &owners,
            fallback.as_deref(),
        ) {
            Ok(report) if report.migrated == 0 && report.skipped.is_empty() => {}
            Ok(report) => tracing::info!(
                migrated = report.migrated,
                skipped = ?report.skipped,
                backup = ?report.backup_dir,
                "团队数据分区收编完成"
            ),
            Err(e) => tracing::warn!("团队数据分区收编失败: {e}"),
        }
    }

    let tasks = Arc::new(TaskManager::new(&data_dir).with_seat(Arc::clone(&seat_slot)));
    // 智能体团队服务（面向用户的多智能体仿真）。
    let agent_teams = Arc::new(ava_server::agent_team::AgentTeamService::new(
        workspace_root.clone(),
        Arc::clone(&agents),
        Arc::clone(&sessions),
        Arc::clone(&tasks),
    ));
    // 内置技能 / 插件已由 ava-app 在启动时播种到用户数据目录，server 只按约定目录读写。
    // 技能管理与会话侧共用同一 `Arc<SkillsManager>` 实例（见上方构造处）。

    // 智能体编排服务（可视化图编排 DAG 执行）：启动期修复遗留 Running 态。
    let orchestration = Arc::new(ava_server::orchestration::OrchestrationService::new(
        data_dir.clone(),
        Arc::clone(&seat_slot),
        workspace_root.clone(),
        Arc::clone(&sessions) as Arc<dyn ava_server::orchestration::OrchestrationTurnHost>,
        Arc::clone(&agents),
        creative.manager(),
    ));
    // 启动期修复：分区按启动时恢复的登录态解析（座位槽尚未绑定，故此处显式传入）。
    orchestration.init(&startup_partition);
    // 回填会话服务弱引用：会话注册表据此构造 OrchestrationRun 工具（Weak 避免成环）。
    sessions.attach_orchestration(Arc::clone(&orchestration));

    // 工作流服务（脚本式确定性编排）：执行载体为子智能体宿主，与 orchestration 独立。
    let workflow = Arc::new(ava_server::workflow::WorkflowService::new(
        data_dir.clone(),
        Arc::clone(&seat_slot),
        Arc::clone(&sessions),
    ));
    // 回填会话服务弱引用：会话注册表据此构造 WorkflowRun 工具（Weak 避免成环）。
    sessions.attach_workflow(Arc::clone(&workflow));

    // 装配后台任务完成通知：任务 settle 后按归属会话注入完成通知
    // （下一轮模型调用前可见；直连订阅 jobs registry settled 广播）。
    sessions.attach_background_notify(&startup_partition);

    // 登录/切号后重置后台任务 spill root（用户级数据隔离阶段四）：jobs settle
    // 输出目录随活跃身份分区切换（分区由订阅到的身份显式构造，不读进程级
    // current_user）。
    // 启动时的首次设置已由 attach_background_notify 完成（此时登录态已恢复）。
    {
        let mut identity_rx = auth.subscribe_identity();
        let data_dir = data_dir.clone();
        tokio::spawn(async move {
            while identity_rx.changed().await.is_ok() {
                // DB 连接池重绑在 `AuthService::refresh_identity` 内同步完成
                // （用户级数据隔离；异步重绑会与紧随登录的请求竞速），此处仅
                // 跟随分区重设后台任务 spill 根目录。
                let partition = {
                    let active = identity_rx.borrow_and_update();
                    active
                        .as_ref()
                        .and_then(|u| UserPartition::for_user(&data_dir, &u.id).ok())
                        .unwrap_or_else(|| UserPartition::public(&data_dir))
                };
                ava_toolkit::background::BackgroundManager::shared()
                    .set_spill_root(partition.jobs());
            }
        });
    }

    // 装配自弱引用：标题 LLM 生成等后台任务经它回读会话服务（meta CAS 写回）。
    sessions.attach_weak_self();

    // 装配会话 run 宿主（M10c-3）：sessions 主链路的 run 编排入口，
    // 广播适配闭包：SessionEvent 直投会话通道 + 未决审批表维护（M10d 起无过渡桥）。
    // 记忆两阶段流水线随宿主注入（run 终态触发）。
    sessions.attach_run_host(Arc::clone(&memory_pipeline));

    // 装配 butler 工具集运行时依赖（M1-③，设计 §5.2）：派发工具面依赖审批桥
    // / 工作空间注册表 / 通知聚合器；须在 butler 会话 ensure 之前回填，保证
    // butler 会话首次创建即注入工具面。
    sessions.attach_butler_deps(ava_server::butler::ButlerDeps {
        ws_approver: Arc::clone(&ws_approver),
        workspaces: Arc::clone(&workspaces),
        notifier: Arc::new(
            ava_server::butler::Notifier::new(channels.event_sender())
                .with_notices(Arc::clone(&seat_slot), data_dir.clone()),
        ),
        agent_teams: Arc::clone(&agent_teams),
    });

    // 装配定时任务管理器：公共任务工具面（`crate::task_tools` 增查改删四件）
    // 全会话注入的数据源，SOLO 对话与 butler 等所有智能体会话共用。
    sessions.attach_tasks(Arc::clone(&tasks));

    // 渠道服务：装配 ChannelManager / ChannelBus，依据配置 + 密钥重建适配器，
    // 并把入站消息路由到会话引擎。会话服务已就绪，注入延迟句柄并启动运行时。
    channels.attach_sessions(Arc::clone(&sessions));
    // 回填渠道服务弱引用：渠道会话重启水合后按会话 id 反查绑定、重建会话级
    // ChannelInfo 工具（与 group_chat 恢复对称）。
    sessions.set_channel_service(Arc::downgrade(&channels));
    // 装配期沿用已恢复的登录态分区重建渠道初始适配器（座位槽尚未绑定；
    // 登录/切号后由端点触达重载）。
    let channel_secrets = ava_server::channels::ChannelSecrets::resolve(
        &startup_partition,
        &secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    channels.rebuild_adapters(&channel_secrets).await;
    channels.start_runtime();
    channels.auto_start().await;

    // 注入 sessions 到内置浏览器命令路由器的延迟句柄（供 WS 广播下发命令）。
    let _ = sessions_holder.set(Arc::clone(&sessions));

    // 构造 A2A v1.0 装配（跨实例协作 Server 侧）：
    // ServerA2aHandler（协议编排，立即返回 Working）→ AvaAgentExecutor（业务执行，
    // 经 SessionService 驱动主 agent 并桥接增量事件）→ JsonRpcAdapter（挂载 /a2a，
    // 托管任务存储/流式/生命周期）。
    // 依赖 `sessions`，须在其创建之后装配。
    let instance_id = ava_server::instance_id::load_or_create_instance_id(&data_dir);
    // 用户配置的实例展示信息（名称/描述/来源），写入 AgentCard 与广场注册。
    let instance_profile = ava_server::app_settings::instance_profile(&data_dir);
    // 阶段 2：A2A Bearer 共享令牌（与 ava-cli 出站侧同名环境变量对称，避免两套令牌）。
    // 配置后为 /a2a、rest SSE 与 well-known 卡片挂 Authenticator，并在卡片声明
    // securitySchemes；未配置保持匿名放行（fail-open），本地/单机行为零变化。
    let a2a_auth_token = std::env::var("AVA_A2A_TOKEN")
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    // 共享的流式后端：handler 执行期间转发增量，adapter 侧 SSE 供客户端订阅。
    let a2a_streaming: Arc<dyn ava_a2a::AsyncStreamingHandler> =
        Arc::new(ava_a2a::InMemoryStreamingHandler::new());
    let a2a_storage = ava_a2a::InMemoryTaskStorage::new();
    let a2a_handler = Arc::new(
        ServerA2aHandler::new(
            Arc::clone(&sessions),
            Arc::clone(&a2a_streaming),
            a2a_storage.clone(),
            a2a_endpoint.clone(),
            instance_id.clone(),
            instance_profile.name.clone(),
            instance_profile.description.clone(),
            instance_profile.owner.clone(),
            instance_profile.skills,
            Arc::clone(&active_workspace),
            data_dir.clone(),
            Arc::clone(&seat_slot),
        )
        // 登录身份订阅：卡片每次生成时现取当前登录用户（`ava.user.*`）。
        .with_identity(auth.subscribe_identity())
        // 认证已挂载 → 卡片声明 securitySchemes（阶段 2）。
        .with_auth_required(/*required*/ a2a_auth_token.is_some())
        // 阶段 4：裁决回填端口——审批/提问挂起为 InputRequired，续发恢复走
        // 前端裁决同一通道（WsApprover / WsQuestionAsker）。
        .with_decision_sink(Arc::new(ava_server::a2a::SessionDecisionSink {
            ws_approver: Arc::clone(&ws_approver),
            question_asker: Arc::clone(&question_asker),
            sessions: Arc::clone(&sessions),
        })),
    );
    // 卡片信息提供者（阶段 6 P2）：闭包每次现取最新卡（含登录身份/技能/签名），
    // 经 AvaAgentInfo 供适配器基础卡与认证扩展卡（GET /a2a/extendedAgentCard）。
    let a2a_agent_info = ava_server::a2a::AvaAgentInfo::new({
        let card_handler = Arc::clone(&a2a_handler);
        move || card_handler.agent_card()
    });
    // push webhook 投递面（阶段 6 P2 + JWT 安全层）：配置经 AsyncNotificationManager
    // 读取（与 JSON-RPC/REST 配置 CRUD 同一 store），请求附 Ed25519 JWT Bearer
    // （iss=实例 id / aud=config.url，公钥经 /.well-known/jwks.json 分发）；签名
    // 设施不可用时 fail-open 回退 config.token——不阻断 webhook 本体。
    let a2a_push_notifier: Arc<dyn ava_a2a::AsyncPushNotifier> =
        Arc::new(ava_a2a::push::JwtPushNotifier::new(
            a2a_storage.clone(),
            a2a_handler.signer().cloned(),
            a2a_handler.instance_id().to_string(),
        ));
    let a2a_adapter = Arc::new(
        ava_a2a::JsonRpcAdapter::new(
            (*a2a_handler).clone(),
            a2a_storage.clone(),
            a2a_storage,
            a2a_agent_info,
        )
        .with_streaming_handler(Arc::clone(&a2a_streaming))
        .with_push_notifier(a2a_push_notifier),
    );

    // 群聊服务（多实例同事群聊）：square 启用时装配总线客户端并启动事件消费；
    // 前端实时事件复用渠道全局事件流（/ws/events，`type` 前缀 `group_*`）。
    let group_chat = match ava_server::app_settings::square_conn(&data_dir) {
        Some(conn) => {
            let service = GroupChatService::new(
                &data_dir,
                &conn.registry_url,
                &conn.websocket_key,
                &instance_id,
                &instance_profile.name,
                channels.event_sender(),
                Arc::clone(&seat_slot),
            );
            // register_on_start：装配本实例卡片提供者，总线上线时幂等补注册到
            // square peers 注册表（square 重启/清库后成员显示名不丢）。
            // 提供者每次现取卡片，登录用户信息变更后无需重启即可刷新。
            if conn.register_on_start {
                let card_handler = Arc::clone(&a2a_handler);
                let provider: ava_server::group_chat::SelfCardProvider = Arc::new(move || {
                    serde_json::to_value(card_handler.agent_card()).unwrap_or(Value::Null)
                });
                service.set_self_card(provider, conn.instance_port);
            }
            // 登录身份变更 → 按同一 peer id 重新注册（串行消费，天然保序）。
            {
                let mut identity_rx = auth.subscribe_identity();
                let reregister = Arc::downgrade(&service);
                tokio::spawn(async move {
                    // 首次变更通知即当前身份，无需额外触发；后续每次变更重新注册。
                    while identity_rx.changed().await.is_ok() {
                        if let Some(service) = reregister.upgrade() {
                            service.request_reregister();
                        }
                    }
                });
            }
            // 注入会话服务（AgentPerceiver 唤起引擎回复）后启动事件消费。
            service.attach_sessions(Arc::clone(&sessions));
            service.start();
            // 消息通知中心（P4）：square 总线 notify.user.* 帧 → /ws/events 事件转发。
            ava_server::notifications::spawn_forwarder(service.bus(), channels.event_sender());
            Some(service)
        }
        None => {
            tracing::info!("square disabled, group chat service not started");
            None
        }
    };

    // 路由索引重建：按生效协议预构建模型级 Provider 实例（P1-e 分发）；
    // 密钥经 model_or_group_key（模型级键回退组键）解析。
    {
        // 装配期沿用已恢复的登录态分区（未登录时即公共根）。
        let partition = startup_partition.clone();
        // 分区索引懒重建数据源：请求分区与索引分区不一致（多账号登录态共存，
        // 启动期活跃身份 ≠ 请求身份）时按请求分区重建，消除 resolve 落空。
        let models_for_source = Arc::clone(&models_store);
        let secrets_for_source = Arc::clone(&secrets);
        let data_dir_for_source = data_dir.clone();
        router_arc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_index_source(Arc::new(move |uid_key: &str| {
                let partition = if uid_key.is_empty() {
                    UserPartition::public(&data_dir_for_source)
                } else {
                    UserPartition::for_user(&data_dir_for_source, uid_key).ok()?
                };
                let records = models_for_source.list(&partition);
                let rows = models_for_source.list_provider_rows(&partition);
                let secrets_inner = Arc::clone(&secrets_for_source);
                Some((
                    records,
                    rows,
                    Arc::new(move |provider: &str, model: &str| {
                        model_or_group_key(
                            &secrets_inner
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner),
                            &partition,
                            provider,
                            model,
                        )
                    }) as ava_server::providers::router::IndexKeyFn,
                ))
            }));
        let records = models_store.list(&partition);
        let rows = models_store.list_provider_rows(&partition);
        let secrets_for_index = Arc::clone(&secrets);
        let index_partition = ava_server::providers::router::ProviderRouter::partition_key(&partition);
        router_arc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .rebuild_models_index(
                &index_partition,
                &records,
                &rows,
                move |provider, model| {
                    model_or_group_key(
                        &secrets_for_index
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner),
                        &partition,
                        provider,
                        model,
                    )
                },
            );
    }
    // 身份切换回调：登录/切号/登出后（AuthService::refresh_identity →
    // rebind_all 分区已切换）同步重建路由索引，与上方启动期重建同构。
    // 缺失则内存索引停留在启动期分区，切号后默认模型键（local:* / custom:*）
    // 对不上 → WS 握手 404「未找到默认模型对应的 Provider」（无流式渲染）。
    // P5：同一回调内完成座位重绑（切号/登出时旧座位失效，常驻循环自行退出）。
    {
        let models_for_switch = Arc::clone(&models_store);
        let secrets_for_switch = Arc::clone(&secrets);
        let router_for_switch = Arc::clone(&router_arc);
        let data_dir_for_switch = data_dir.clone();
        let seat_for_switch = Arc::clone(&seat_slot);
        let sessions_for_switch = Arc::clone(&sessions);
        let channels_for_switch = Arc::clone(&channels);
        let agent_teams_for_switch = Arc::clone(&agent_teams);
        auth.set_on_identity_switch(Arc::new(move |partition: &UserPartition| {
            // 分区由刷新链路显式传入（不再读进程级当前用户）。
            let records = models_for_switch.list(partition);
            let rows = models_for_switch.list_provider_rows(partition);
            let secrets_inner = Arc::clone(&secrets_for_switch);
            let index_partition =
                ava_server::providers::router::ProviderRouter::partition_key(partition);
            let key_partition = partition.clone();
            router_for_switch
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .rebuild_models_index(&index_partition, &records, &rows, move |provider, model| {
                    model_or_group_key(
                        &secrets_inner
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner),
                        &key_partition,
                        provider,
                        model,
                    )
                });
            // 座位重绑（P5）：同一 uid 重复登录保留原座位实例（常驻循环不重
            // 建）；切号/登出使旧座位失效并清空槽位。仅在座位实际变更时装配
            // 常驻链；装配为异步，后台执行避免阻塞同步回调。
            let owner = partition
                .uid()
                .and_then(|uid| ava_server::seat::SeatOwner::new(&data_dir_for_switch, uid).ok());
            if seat_for_switch.bind(owner.clone()) {
                if let Some(owner) = owner {
                    let sessions = Arc::clone(&sessions_for_switch);
                    let channels = Arc::clone(&channels_for_switch);
                    let agent_teams = Arc::clone(&agent_teams_for_switch);
                    tokio::spawn(async move {
                        if let Err(e) =
                            ava_server::butler::activation::activate(&sessions, &channels, &agent_teams, owner)
                                .await
                        {
                            // 失败已在 activate 内落座位状态并广播 butler_activation 事件
                            // （前端状态条可见），此处仅留运行日志（UX 评审 P0-1）。
                            tracing::warn!(%e, "登录回调 butler 激活失败");
                        }
                    });
                }
            }
        }));
    }
    // 总管家装配（设计 ava-super-agent-butler-design.md §5.10）：恢复/创建
    // butler 常驻会话并挂起待唤醒（roster 对账 M1-②；结算回灌 M1-④）。
    // 时序：须在上方 `rebuild_models_index` 之后——ensure 内 build_run_handle
    // 依赖默认模型路由（否则启动即「未找到默认模型对应的 Provider」）。
    // P5 座位显式化：常驻单例以登录身份为座位（SeatOwner），禁止启动时猜测
    // uid。sidecar 早于登录启动时无登录用户，常驻链不激活（保留「未登录不
    // 启动」语义并明确日志）；登录态恢复（AuthService 活跃身份显式可查，
    // 不依赖进程级 current_user）则按该 uid 绑定座位。
    // SessionEventSource / 审批代理 / 心跳 / 文件监听 / IM 入站装配统一收敛到
    // `butler::activation::activate`（P5：登录回调复用同一装配顺序）。
    match auth.active_user().map(|u| u.id) {
        Some(uid) => match ava_server::seat::SeatOwner::new(&data_dir, &uid) {
            Ok(owner) => {
                let changed = seat_slot.bind(Some(Arc::clone(&owner)));
                if changed {
                    if let Err(e) =
                        ava_server::butler::activation::activate(&sessions, &channels, &agent_teams, owner)
                            .await
                    {
                        // 失败已在 activate 内落座位状态并广播事件（UX 评审 P0-1）。
                        tracing::warn!(%e, "启动恢复 butler 激活失败");
                    }
                }
            }
            Err(e) => eprintln!("butler seat init: {e}"),
        },
        None => {
            tracing::info!("未登录：butler 常驻链不激活（登录后由座位装配接管）");
        }
    }
    // STT（语音输入）服务：设置 + 本地模型存储 + 供应商转写分派
    // （密钥取 secrets `provider:{name}`，base_url 取 providers 注册表）。
    let stt = Arc::new(
        ava_server::stt::SttService::new(
            &data_dir,
            Arc::clone(&seat_slot),
            Arc::clone(&secrets),
            Arc::clone(&providers),
        )
        .unwrap_or_else(|e| panic!("stt service init failed: {e}")),
    );
    // ComfyUI 连接服务：连接配置（app-settings `comfy` 分节）+ 密钥（secrets `comfy:api_token`）
    // + 工作流库（<data_dir>/comfy/workflows）+ 启用表（workflow-tools.json）。
    let comfy = Arc::new(ComfyService::new(
        &data_dir,
        app_settings.clone(),
        Arc::clone(&secrets),
    ));
    comfy.migrate_legacy_workflows(); // 一次性并入历史创作侧 comfyui 供应商遗留的工作流。
    sessions.attach_comfy(Arc::clone(&comfy));
    // ComfyWorkflow 编排节点执行取用 comfy 服务（构造顺序晚于 orchestration，回填）。
    orchestration.attach_comfy(Arc::clone(&comfy));
    // TTS（语音合成）服务：配置（app-settings `tts` 分节）+ 密钥（secrets `provider:dashscope`）
    // + 产物缓存（<data_dir>/audio/tts）。
    let tts = Arc::new(TtsService::new(app_settings.clone(), Arc::clone(&secrets)));
    sessions.attach_tts(Arc::clone(&tts));
    // 飞书扫码注册会话：成功落盘凭证后经 channels 重建适配器并自动建连。
    let feishu_register = Arc::new(channels_feishu_register::FeishuRegisterSession::new(
        Arc::clone(&channels),
        Arc::clone(&secrets),
    ));
    // 钉钉扫码注册会话：成功落盘凭证后经 channels 重建适配器并自动建连。
    let dingtalk_register = Arc::new(channels_dingtalk_register::DingTalkRegisterSession::new(
        Arc::clone(&channels),
        Arc::clone(&secrets),
    ));
    // 企业认证网关客户端（square 唯一账号权威源转发；初始化失败与 secret store 同级 panic）。
    let enterprise = ava_server::enterprise_auth::EnterpriseClient::new()
        .unwrap_or_else(|e| panic!("enterprise client init failed: {e}"));

    Arc::new(AppState {
        router: router_arc,
        providers,
        models: models_store,
        secrets,
        enterprise,
        memory,
        trust: Arc::clone(&trust),
        grants: Mutex::new(SessionGrants::new()),
        skills,
        mcp,
        creative,
        welcome,
        browser,
        browser_router,
        terminal: Arc::new(ava_server::terminal::TerminalService::new()),
        git: Arc::new(ava_server::git::GitService::new()),
        workspace_root,
        data_dir,
        server_port,
        active_workspace,
        sessions,
        workspaces,
        ws_approver,
        question_asker,
        directory_requester,
        plan_approver,
        a2a_handler,
        a2a_adapter,
        auth,
        agents,
        quick_commands,
        agent_teams,
        orchestration,
        workflow,
        extra_tools: extra_tools_shared,
        tasks,
        plugins,
        computer_use,
        cua_consents,
        cua_preview,
        stt,
        app_settings,
        comfy,
        tts,
        channels,
        feishu_register,
        dingtalk_register,
        group_chat,
        shutdown_tx,
        seat: Arc::clone(&seat_slot),
        // 镜像 token：uuid v4 simple 形态（32 位 hex，122 位随机量），不可枚举。
        serve_token: uuid::Uuid::new_v4().simple().to_string(),
        memory_pipeline: Arc::clone(&memory_pipeline),
    })
}

/// 启动期一次性迁移：旧哈希项目目录 / workspaces 表 id / skill-learning 锚定 id
/// → dsh 式可读键（幂等；无法归属的历史目录原样保留，不丢数据）。
fn run_workspace_data_migration(
    data_dir: &std::path::Path,
    partition: &ava_harness::transcript::UserPartition,
) {
    use ava_harness::transcript::migration::{legacy_project_dir_id, migrate_legacy_project_dirs};

    // 已知工作区路径候选：workspaces 表 + active_workspace.json。
    let workspaces = WorkspaceService::new(data_dir);
    let mut known: Vec<String> = workspaces
        .list(partition)
        .into_iter()
        .map(|info| info.path)
        .collect();
    let active_ws_file = data_dir.join("active_workspace.json");
    if let Ok(raw) = std::fs::read_to_string(&active_ws_file) {
        // 容忍历史文件可能携带的 UTF-8 BOM（部分编辑器/PowerShell 写入产物）。
        let raw = raw.trim_start_matches('\u{feff}');
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(raw.trim()) {
            if let Some(ws) = value.as_str() {
                known.push(ws.to_string());
            }
        }
    }
    known.sort();
    known.dedup();

    // 1) projects/ 旧哈希目录 → 可读键目录。
    match migrate_legacy_project_dirs(data_dir, &known) {
        Ok(records) => {
            for record in &records {
                match &record.action {
                    ava_harness::transcript::migration::LegacyMigrationAction::Renamed { to } => {
                        tracing::info!(
                            "项目目录迁移: {} -> {}（{}）",
                            record.dir,
                            to,
                            record.workspace.as_deref().unwrap_or("?")
                        );
                    }
                    ava_harness::transcript::migration::LegacyMigrationAction::Merged {
                        to,
                        moved,
                        skipped,
                    } => {
                        tracing::info!(
                            "项目目录合并: {} -> {}（移入 {moved}，跳过冲突 {skipped}）",
                            record.dir,
                            to
                        );
                    }
                    ava_harness::transcript::migration::LegacyMigrationAction::Unmatched => {
                        tracing::warn!("项目目录未能归属工作区，保持原样: {}", record.dir);
                    }
                    _ => {}
                }
            }
        }
        Err(e) => tracing::warn!("项目目录迁移失败: {e}"),
    }

    // 2) 旧 id → 新 id 映射。历史目录的哈希输入存在两种形态：
    //    workspaces 表/运行时 canonicalize 产物带 `\\?\` 前缀（verbatim），
    //    active_workspace.json 等为普通路径。两种形态的旧 id 都要覆盖，
    //    新 id 统一由 project_dir_for（内部剥离 verbatim 前缀）产出。
    let mut mappings: Vec<(String, String)> = Vec::new();
    for ws in &known {
        let mut forms = vec![ws.clone()];
        let cleaned = ava_harness::transcript::strip_verbatim_prefix(ws);
        if cleaned != *ws {
            forms.push(cleaned);
        }
        for form in forms {
            let old = legacy_project_dir_id(std::path::Path::new(&form));
            let new = ava_harness::transcript::project_dir_for(std::path::Path::new(&form));
            if old != new && !mappings.iter().any(|(existing, _)| existing == &old) {
                mappings.push((old, new));
            }
        }
    }
    if mappings.is_empty() {
        return;
    }

    // 3) workspaces 表 id 改写。
    match workspaces.migrate_workspace_ids(partition, &mappings) {
        Ok(n) if n > 0 => tracing::info!("workspaces 表 id 迁移完成: {n} 行"),
        Ok(_) => {}
        Err(e) => tracing::warn!("workspaces 表 id 迁移失败: {e}"),
    }

    // 4) skill-learning 锚定 id 改写（目录 + projects.json + JSON 内 project_id 字段）。
    match ava_skill_learning::migrate_legacy_project_ids(None, &mappings) {
        Ok((dirs, files)) if dirs + files > 0 => {
            tracing::info!("skill-learning 项目 id 迁移完成: {dirs} 目录 / {files} 文件");
        }
        Ok(_) => {}
        Err(e) => tracing::warn!("skill-learning 项目 id 迁移失败: {e}"),
    }
}

impl AppState {
    /// 会话持久化数据目录。
    fn data_dir(&self) -> PathBuf {
        self.data_dir.clone()
    }

    /// 群聊服务句柄（square 未启用时返回 503）。
    fn group_chat(&self) -> Result<&Arc<GroupChatService>, (axum::http::StatusCode, String)> {
        self.group_chat.as_ref().ok_or_else(|| {
            (
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "square (instance registry) not enabled".to_string(),
            )
        })
    }

    /// 当前激活工作空间路径。
    pub async fn active_workspace(&self) -> Option<String> {
        self.active_workspace.read().await.clone()
    }

    /// 设置当前激活工作空间路径并持久化到 `data_dir/active_workspace.json`；
    /// `None` 表示回退到默认工作空间根。
    ///
    /// 路径真的变化时额外投递一封「工作空间切换」信件（kill switch 门禁在
    /// `deliver_switch` 内）：管家须立刻感知用户进入了哪个项目并主动汇报，
    /// 而不是等下一次心跳。
    pub async fn set_active_workspace(&self, path: Option<&str>, partition: &UserPartition) {
        let previous = self.active_workspace.read().await.clone();
        *self.active_workspace.write().await = path.map(str::to_string);
        // 技能管理跟随激活工作区：project scope 技能落盘/发现目录随之切换，
        // 否则导入的技能会写到边车 cwd 下 `.ava/skills`，前端按激活工作区扫描不可见。
        if let Some(ws) = path {
            self.skills.set_workspace(std::path::Path::new(ws));
        }
        let json = serde_json::to_string(&path).unwrap_or_else(|_| "null".to_string());
        let _ = std::fs::write(
            self.data_dir
                .join(ava_server::butler::ACTIVE_WORKSPACE_FILE),
            json,
        );
        tracing::debug!(?path, "active workspace updated");
        // 启动期前端会把持久化的同一路径重报一次（RwLock 已从文件水合）：
        // 旧值相等即视为未切换，不发信件。
        let switched = path.filter(|new_path| previous.as_deref() != Some(*new_path));
        if let Some(new_path) = switched {
            let sessions = Arc::clone(&self.sessions);
            let workspaces = Arc::clone(&self.workspaces);
            let new_path = new_path.to_string();
            // 切换信件依赖 butler 座位分区（P5）：用请求身份的分区显式传递。
            let partition = partition.clone();
            // 后台投递：不阻塞 PUT 响应，投递失败只告警（切换本身已生效）。
            tokio::spawn(async move {
                if let Err(err) = ava_server::butler::deliver_switch(
                    &sessions,
                    &workspaces,
                    &partition,
                    &new_path,
                )
                .await
                {
                    tracing::warn!(workspace = %new_path, error = %err, "工作空间切换信件投递失败");
                }
            });
        }
    }
}

/// 构建 axum 路由（Origin 门禁全局套用）。
fn build_router(state: SharedState) -> Router {
    // ACP 远程接入：在 /acp 上挂载 WS/HTTP 通道（复用 server 会话服务装配）。
    // P2-d-3：不再静默回退硬编码模型——env 缺失时置空串并在调用期明确报错。
    let default_model = std::env::var("AVA_DEFAULT_MODEL").unwrap_or_else(|_| {
        tracing::error!(
            "未设置 AVA_DEFAULT_MODEL：/acp 通道默认模型不可用，相关请求将在解析期报错"
        );
        String::new()
    });
    let acp_ctx = ava_server::acp::AcpContext::new(
        Arc::clone(&state.sessions),
        state.workspace_root.clone(),
        state.data_dir(),
        Arc::clone(&state.seat),
        default_model,
        state.extra_tools.clone(),
    );
    // acp_router 为无状态 Router<()>；with_state(()) 后由 merge 目标推断状态类型。
    let acp_router = ava_server::acp::serve_ws(acp_ctx).with_state(());

    // 阶段 2：A2A Bearer 共享令牌（与 build_state 装配处同一进程级 env 常量，
    // 重复读取无一致性问题）。配置后 well-known 卡片与 /a2a 挂 Bearer 认证。
    let a2a_auth_token = std::env::var("AVA_A2A_TOKEN")
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());

    let router = Router::new()
        .route("/v1/health", get(health))
        .route("/v1/auth/register", post(auth_register))
        .route("/v1/auth/login", post(auth_login))
        .route("/v1/auth/logout", post(auth_logout))
        .route("/v1/auth/me", get(auth_me).patch(auth_update_profile))
        .route("/v1/auth/me/password", post(auth_change_password))
        // 企业认证网关（square 唯一账号权威源，方案 5.3）。
        .route("/v1/auth/authority", get(auth_authority))
        .route(
            "/v1/auth/enterprise/server-info",
            get(enterprise_server_info),
        )
        .route("/v1/auth/enterprise/register", post(enterprise_register))
        .route("/v1/auth/enterprise/login", post(enterprise_login))
        .route("/v1/auth/enterprise/password", post(enterprise_password))
        // 消息通知中心（P4）：square 通知唯一后端代理（响应体原样透传）。
        .route("/v1/notifications", get(notification_list))
        .route(
            "/v1/notifications/unread-count",
            get(notification_unread_count),
        )
        .route("/v1/notifications/read-all", post(notification_read_all))
        .route("/v1/notifications/{id}/read", post(notification_read))
        // 广场积分/用量代理：企业账号用量统计页（响应体原样透传）。
        .route(
            "/v1/square/credits",
            get(routes::square_credits::my_credits),
        )
        .route("/v1/square/usage", get(routes::square_credits::my_usage))
        .route(
            "/v1/square/usage/logs",
            get(routes::square_credits::my_usage_logs),
        )
        .route("/v1/chat/completions", post(chat_completion))
        // square-gw 代理（A4，方案 §3.6）：内置模型 OpenAI 兼容转发（SSE 字节
        // 流透传 + D7 错误映射）。主链挂载即受 login_guard 保护（不进公开白名单）。
        .route(
            "/square-gw/v1/chat/completions",
            post(routes::square_gw::chat_completions),
        )
        .route("/v1/models", get(list_models).post(create_model))
        .route(
            "/v1/models/{id}",
            get(get_model).patch(update_model).delete(delete_model),
        )
        .route("/v1/models/providers", post(create_provider))
        .route(
            "/v1/models/providers/{name}",
            patch(update_provider).delete(delete_provider),
        )
        .route("/v1/models/default", post(set_default_model))
        .route(
            "/v1/model-policy",
            get(get_model_policy).put(set_model_policy),
        )
        .route("/v1/models/fetch", post(fetch_models))
        .route("/v1/models/catalog", post(models_catalog))
        .route("/v1/models/{target}/test", post(test_model))
        .route(
            "/v1/providers",
            get(list_providers).post(create_provider_row),
        )
        .route("/v1/providers/{name}", delete(delete_provider_row))
        .route("/v1/providers/{name}/key", put(update_provider_key))
        .route("/v1/providers/{name}/sync", post(sync_provider_models))
        .route("/v1/skills", get(list_skills).post(create_skill))
        .route("/v1/skills/search", post(search_skills))
        .route(
            "/v1/skills/{name}",
            get(get_skill).patch(update_skill).delete(delete_skill),
        )
        .route("/v1/skills/{name}/enabled", post(set_skill_enabled))
        .route("/v1/skills/square", get(list_square_skills))
        .route(
            "/v1/skills/square/{name}/install",
            post(install_square_skill),
        )
        .route(
            "/v1/skills/import",
            post(import_skill).layer(axum::extract::DefaultBodyLimit::max(50 * 1024 * 1024)),
        )
        .route("/v1/skill-hub/skills", get(search_hub_skills))
        .route("/v1/skill-hub/skills/{slug}", get(get_hub_skill))
        .route("/v1/skill-hub/install", post(install_hub_skill))
        .route(
            "/v1/computer-use/settings",
            get(get_settings).put(put_settings),
        )
        .route("/v1/computer-use/permissions", get(get_permissions))
        .route(
            "/v1/computer-use/consents",
            get(list_consents).delete(clear_consents),
        )
        .route(
            "/v1/computer-use/consents/{app_key}",
            delete(delete_consent),
        )
        .route(
            "/v1/computer-use/previews/{window_key}/retry",
            post(preview_retry),
        )
        .route(
            "/v1/computer-use/previews/{window_key}/pin",
            post(preview_pin),
        )
        .route(
            "/v1/computer-use/previews/{window_key}",
            delete(preview_dismiss),
        )
        .route(
            "/v1/stt/settings",
            get(get_stt_settings).put(put_stt_settings),
        )
        .route("/v1/stt/models", get(list_stt_models))
        .route("/v1/stt/models/{id}/download", post(download_stt_model))
        .route("/v1/stt/models/{id}/cancel", post(cancel_stt_download))
        .route("/v1/stt/models/{id}", delete(delete_stt_model))
        // transcribe 请求体为 WAV 原始字节（≤8MB），须覆盖 axum 默认 2MB body 限制。
        .route(
            "/v1/stt/transcribe",
            post(transcribe_stt).layer(axum::extract::DefaultBodyLimit::max(8 * 1024 * 1024)),
        )
        .route("/v1/stt/realtime", get(realtime_stt))
        .route("/v1/tts/synthesize", post(synthesize_tts))
        .route("/v1/tts/audio", get(get_tts_audio))
        .route("/v1/settings", get(get_app_settings).put(put_app_settings))
        .route(
            "/v1/comfy/connection",
            get(get_comfy_connection).put(put_comfy_connection),
        )
        .route("/v1/comfy/connection/test", post(test_comfy_connection))
        .route("/v1/comfy/workflows", get(list_comfy_workflows))
        .route("/v1/comfy/workflows/refresh", post(refresh_comfy_workflows))
        .route(
            "/v1/comfy/workflows/{name}",
            patch(update_comfy_workflow).delete(delete_comfy_workflow),
        )
        // run 请求体含多槽位 base64 图片（单图上限 20MB），须覆盖 axum 默认 2MB body 限制。
        .route(
            "/v1/comfy/workflows/{name}/run",
            post(run_comfy_workflow).layer(axum::extract::DefaultBodyLimit::max(100 * 1024 * 1024)),
        )
        .route("/v1/skill-learning/status", get(get_status))
        .route("/v1/skill-learning/observations", get(list_observations))
        .route("/v1/skill-learning/instincts", get(list_instincts))
        .route("/v1/skill-learning/evolve", post(evolve))
        .route("/v1/skill-learning/prune", post(prune))
        .route("/v1/skill-learning/promote", post(promote))
        .route(
            "/v1/mcp/servers",
            get(list_mcp_servers).post(create_mcp_server),
        )
        .route(
            "/v1/mcp/servers/{name}",
            patch(update_mcp_server).delete(delete_mcp_server),
        )
        .route("/v1/mcp/servers/{name}/test", post(test_mcp_server))
        .route("/v1/mcp/servers/{name}/tools", get(list_mcp_tools))
        .route("/v1/mcp/disconnect", post(disconnect_mcp))
        .route("/v1/secrets", get(list_secrets))
        .route("/v1/secrets/{key}", post(set_secret).delete(delete_secret))
        .route("/v1/memory", get(list_memory).post(save_memory))
        .route("/v1/memory/status", get(memory_status))
        .route(
            "/v1/memory/{file}",
            get(read_memory).put(update_memory).delete(delete_memory),
        )
        .route("/v1/welcome", get(get_welcome))
        .route("/v1/welcome/refresh", post(refresh_welcome))
        .route("/v1/goal", get(get_goal).post(set_goal).delete(clear_goal))
        .route("/v1/workspace/trust", get(workspace_trust))
        .route("/v1/workspace/trust", post(set_workspace_trust))
        .route("/v1/sessions/grants", get(get_grants).post(set_grants))
        .route("/v1/sessions/running", get(running_sessions))
        .route("/v1/approvals/reply", post(approval_reply))
        .route("/v1/questions/answer", post(question_answer))
        .route("/v1/directory/reply", post(directory_reply))
        .route("/v1/plan/reply", post(plan_reply))
        .route("/v1/sessions/title", post(session_title))
        .route("/v1/sessions", get(list_sessions).post(create_session))
        .route("/v1/sessions/archived", get(list_archived_sessions))
        // butler 端点读写本进程常驻座位的数据：座位级 409 门禁（P5）。
        .nest(
            "/v1/butler",
            axum::Router::new()
                .route("/session", get(get_butler_session))
                .route("/activate", post(post_butler_activate))
                .route(
                    "/settings",
                    get(get_butler_settings).put(put_butler_settings),
                )
                .route(
                    "/conversation",
                    get(get_butler_conversation).post(post_butler_conversation),
                )
                .route("/conversation/search", get(search_butler_conversation))
                .route("/conversation/card", put(put_butler_card_action))
                .route("/notices", get(get_butler_notices))
                .route("/roster", get(get_butler_roster))
                .route_layer(axum::middleware::from_fn_with_state(
                    Arc::clone(&state.seat),
                    ava_server::middleware::seat_guard,
                )),
        )
        .route(
            "/v1/sessions/{id}",
            get(get_session)
                .patch(rename_session)
                .delete(delete_session),
        )
        .route("/v1/sessions/{id}/archive", post(archive_session))
        .route("/v1/sessions/{id}/unarchive", post(unarchive_session))
        .route("/v1/sessions/{id}/messages", get(session_messages))
        .route("/v1/sessions/{id}/approvals", get(session_approvals))
        .route("/v1/sessions/{id}/queue", get(session_queue))
        .route("/v1/sessions/{id}/todos", get(session_todos))
        .route(
            "/v1/sessions/{id}/context-usage",
            get(session_context_usage),
        )
        .route("/v1/sessions/{id}/send", post(session_send))
        .route("/v1/sessions/{id}/fork", post(fork_session))
        .route("/v1/sessions/{id}/interrupt", post(session_interrupt))
        .route(
            "/v1/sessions/{id}/steering/{item_id}",
            delete(session_cancel_steering).patch(session_edit_steering),
        )
        .route(
            "/v1/sessions/{id}/steering/{item_id}/promote",
            post(session_promote_steering),
        )
        .route("/v1/sessions/{id}/compact", post(session_compact))
        .route("/v1/sessions/{id}/retry", post(session_retry))
        .route(
            "/v1/sessions/{id}/approval-tier",
            get(get_approval_tier).post(set_approval_tier),
        )
        .route(
            "/v1/sessions/{id}/workflow-state",
            get(get_workflow_state).post(set_workflow_state),
        )
        .route(
            "/v1/sessions/{id}/permission-rules",
            get(get_permission_rules).post(set_permission_rules),
        )
        .route("/v1/sessions/{id}/plan-file", get(get_plan_file))
        .route(
            "/v1/sessions/{id}/agent",
            get(get_session_agent).post(session_set_agent),
        )
        .route(
            "/v1/sessions/{id}/model-selection",
            put(routes::sessions::set_model_selection),
        )
        .route("/v1/agents", get(list_agents).post(create_agent))
        .route(
            "/v1/agents/{agent_type}",
            get(get_agent).patch(update_agent).delete(delete_agent),
        )
        // 快捷指令（自定义斜杠指令 + 提示词模板）。
        .route(
            "/v1/quick-commands",
            get(list_quick_commands).post(create_quick_command),
        )
        .route(
            "/v1/quick-commands/{id}",
            patch(update_quick_command).delete(delete_quick_command),
        )
        .route(
            "/v1/agent-teams",
            get(list_agent_teams).post(create_agent_team),
        )
        .route("/v1/agent-teams/available-agents", get(available_agents))
        .route("/v1/agent-teams/generate-agents", post(generate_agents))
        .route(
            "/v1/agent-teams/{team_id}",
            get(get_agent_team).delete(delete_agent_team),
        )
        .route("/v1/agent-teams/{team_id}/tasks", get(get_team_tasks))
        .route(
            "/v1/agent-teams/{team_id}/consensus",
            get(get_team_consensus),
        )
        .route("/v1/agent-teams/{team_id}/messages", get(get_team_messages))
        .route("/v1/agent-teams/{team_id}/start", post(start_agent_team))
        .route("/v1/agent-teams/{team_id}/stop", post(stop_agent_team))
        .route(
            "/v1/agent-teams/{team_id}/intervene",
            post(intervene_agent_team),
        )
        .route(
            "/v1/agent-teams/{team_id}/tasks/{task_id}/link-todo",
            post(link_team_task_todo),
        )
        .route(
            "/v1/agent-teams/{team_id}/tasks/{task_id}/export",
            post(export_team_task),
        )
        .route("/ws/agent-teams/{team_id}", get(agent_team_ws_upgrade))
        .route("/v1/tasks", get(list_tasks).post(create_task))
        .route("/v1/tasks/{id}", patch(update_task).delete(delete_task))
        .route("/v1/tasks/{id}/toggle", post(toggle_task))
        .route("/v1/tasks/{id}/run", post(run_task_now))
        // 智能体编排（Orchestration）端点。
        .route(
            "/v1/orchestration/sessions",
            get(list_orchestration_sessions).post(create_orchestration_session),
        )
        .route(
            "/v1/orchestration/published",
            get(list_published_orchestrations),
        )
        .route(
            "/v1/orchestration/sessions/{id}",
            get(get_orchestration_session)
                .patch(rename_orchestration_session)
                .delete(delete_orchestration_session),
        )
        .route(
            "/v1/orchestration/sessions/{id}/graph",
            put(update_orchestration_graph),
        )
        .route(
            "/v1/orchestration/sessions/{id}/run",
            post(run_orchestration_session),
        )
        .route(
            "/v1/orchestration/sessions/{id}/stop",
            post(stop_orchestration_session),
        )
        .route(
            "/v1/orchestration/sessions/{id}/publish",
            post(publish_orchestration_session).get(get_orchestration_publish),
        )
        .route(
            "/v1/orchestration/sessions/{id}/invoke",
            post(invoke_orchestration_session),
        )
        .route(
            "/v1/orchestration/sessions/{id}/runs",
            get(list_orchestration_runs),
        )
        .route(
            "/v1/orchestration/sessions/{id}/runs/{run_id}",
            get(get_orchestration_run),
        )
        .route(
            "/v1/orchestration/sessions/{id}/runs/{run_id}/human-input",
            post(submit_orchestration_human_input),
        )
        .route(
            "/v1/orchestration/sessions/{id}/export",
            get(export_orchestration_dsl),
        )
        .route("/v1/orchestration/import", post(import_orchestration_dsl))
        .route(
            "/v1/orchestration/sessions/{id}/versions",
            get(list_orchestration_versions),
        )
        .route(
            "/v1/orchestration/sessions/{id}/versions/{version}",
            get(get_orchestration_version),
        )
        .route(
            "/v1/orchestration/sessions/{id}/versions/{version}/rollback",
            post(rollback_orchestration_version),
        )
        .route(
            "/v1/orchestration/sessions/{id}/nodes/{node_id}/clear-chat",
            post(clear_orchestration_node_chat),
        )
        .route(
            "/v1/orchestration/sessions/{id}/nodes/{node_id}/test-run",
            post(test_run_orchestration_node),
        )
        .route(
            "/v1/orchestration/node-metadata",
            get(orchestration_node_metadata),
        )
        .route("/ws/orchestration/{id}", get(orchestration_ws_upgrade))
        // 工作流（Workflow）端点（脚本式确定性编排，独立于 orchestration）。
        .route(
            "/v1/workflow/runs",
            get(list_workflow_runs).post(create_workflow_run),
        )
        .route("/v1/workflow/runs/{id}", get(get_workflow_run))
        .route("/v1/workflow/runs/{id}/kill", post(kill_workflow_run))
        .route("/v1/workflow/runs/{id}/resume", post(resume_workflow_run))
        .route("/v1/workflow/named", get(list_named_workflows))
        .route("/ws/workflow/{id}", get(workflow_ws_upgrade))
        // 插件（Plugin）端点。
        .route("/v1/plugins", get(list_plugins))
        .route("/v1/plugins/builtin", get(list_builtin_plugins))
        .route("/v1/plugins/install", post(install_plugin))
        .route("/v1/plugins/builtin/install", post(install_builtin_plugin))
        .route("/v1/plugins/{id}", get(get_plugin).delete(delete_plugin))
        .route("/v1/plugins/{id}/enabled", post(set_plugin_enabled))
        .route("/v1/plugins/{id}/document", get(get_plugin_document))
        .route(
            "/v1/plugins/{id}/config",
            get(get_plugin_config).put(set_plugin_config),
        )
        .route(
            "/v1/workspaces",
            get(list_workspaces).post(register_workspace),
        )
        .route("/v1/workspaces/{id}", delete(remove_workspace))
        .route("/v1/workspaces/{id}/name", put(rename_workspace))
        .route(
            "/v1/workspaces/active",
            get(get_active_workspace).put(set_active_workspace),
        )
        .route("/ws/session/{id}", get(session_ws_upgrade))
        .route("/ws/events", get(events_ws_upgrade))
        .route("/v1/ws", get(ws_upgrade))
        // A2A well-known 卡片与 JSON-RPC 端点（a2a-rs 装配：SendMessage/GetTask/
        // CancelTask 等；合并 rest_router 提供 `/tasks/{id}/subscribe` SSE 订阅）。
        // 阶段 2：`AVA_A2A_TOKEN` 配置后两者均挂 Bearer Authenticator（401 +
        // JSON-RPC 鉴权错误体）；未配置保持匿名（fail-open）。与 acp_router 同
        // 技巧：无状态 Router<()> 经 with_state 重标注为外层状态类型。
        .merge({
            let router = axum::Router::new()
                .route("/.well-known/agent-card.json", get(agent_card))
                .with_state(state.clone());
            match a2a_auth_token.as_ref() {
                Some(t) => ava_server::a2a_auth::with_a2a_auth(router, t),
                None => router,
            }
        })
        // JWKS 公钥分发（阶段 6 P2 补充）：webhook JWT 验签方无令牌，公开挂载。
        .route(
            "/.well-known/jwks.json",
            get(a2a_jwks).with_state(state.clone()),
        )
        .nest("/a2a", {
            let router = ava_a2a::jsonrpc_router(Arc::clone(&state.a2a_adapter))
                .merge(ava_a2a::rest_router(Arc::clone(&state.a2a_adapter)))
                .with_state(());
            match a2a_auth_token.as_ref() {
                Some(t) => ava_server::a2a_auth::with_a2a_auth(router, t),
                None => router,
            }
        })
        .route("/v1/a2a/discover", post(a2a_discover))
        .route("/v1/a2a/delegate", post(a2a_delegate))
        .route("/v1/a2a/square/register", post(a2a_square_register))
        .route("/v1/a2a/square/peers", get(a2a_square_peers))
        // 创作（Creative）模块端点。
        // 创作供应商只读列表（供应商配置/密钥由统一模型引擎管理，创作侧仅读 name+模型）。
        .route("/v1/creative/providers", get(creative_list_providers))
        .route("/v1/creative/models/sync", post(creative_sync_models))
        .route("/v1/creative/models", get(creative_list_models))
        .route(
            "/v1/creative/tasks",
            post(creative_submit_task).get(creative_list_tasks),
        )
        .route("/v1/creative/tasks/{id}", get(creative_get_task))
        .route(
            "/v1/creative/defaults",
            get(creative_get_defaults).put(creative_save_defaults),
        )
        .route(
            "/v1/creative/canvases",
            get(creative_list_canvases).post(creative_save_canvas),
        )
        .route("/v1/creative/canvases/{id}", delete(creative_delete_canvas))
        // 外部聊天渠道端点。
        .route("/v1/channels", get(list_channels))
        .route("/v1/channels/config", get(get_config).put(put_config))
        .route("/v1/channels/{channel}/secret", post(set_channel_secret))
        .route("/v1/channels/{channel}/test", post(test_channel))
        .route("/v1/channels/{channel}/start", post(start_channel))
        .route("/v1/channels/{channel}/stop", post(stop_channel))
        .route("/v1/channels/{channel}/status", get(channel_status))
        .route("/v1/channels/wechat/qr", get(wechat_qr))
        .route("/v1/channels/wechat/qr/status", get(wechat_qr_status))
        .route("/v1/channels/wechat/remove", post(wechat_remove))
        // 飞书扫码注册（OAuth Device Flow）：发起 / 取消 / 状态轮询 / 移除账号。
        .route(
            "/v1/channels/feishu/register/start",
            post(channels_feishu_register::register_start),
        )
        .route(
            "/v1/channels/feishu/register/cancel",
            post(channels_feishu_register::register_cancel),
        )
        .route(
            "/v1/channels/feishu/register/status",
            get(channels_feishu_register::register_status),
        )
        .route(
            "/v1/channels/feishu/remove",
            post(channels_feishu_register::remove),
        )
        // 钉钉扫码注册（device-code）：发起 / 取消 / 状态轮询 / 移除账号。
        .route(
            "/v1/channels/dingtalk/register/start",
            post(channels_dingtalk_register::register_start),
        )
        .route(
            "/v1/channels/dingtalk/register/cancel",
            post(channels_dingtalk_register::register_cancel),
        )
        .route(
            "/v1/channels/dingtalk/register/status",
            get(channels_dingtalk_register::register_status),
        )
        .route(
            "/v1/channels/dingtalk/remove",
            post(channels_dingtalk_register::remove),
        )
        // 群聊（多实例同事群聊）端点。
        .route("/v1/groups", get(list_groups).post(create_group))
        .route("/v1/groups/{id}", get(get_group))
        .route("/v1/groups/{id}/members", post(add_members))
        .route("/v1/groups/{id}/accept", post(accept_invite))
        .route("/v1/groups/{id}/decline", post(decline_invite))
        .route("/v1/groups/{id}/leave", post(leave_group))
        .route("/v1/groups/{id}/dissolve", post(dissolve_group))
        .route(
            "/v1/groups/{id}/messages",
            get(list_messages).post(send_message),
        )
        .route("/v1/groups/{id}/read", post(mark_read))
        .route("/v1/groups/{id}/settings", put(update_settings))
        .route("/v1/groups/{id}/files", get(list_files).post(upload_file))
        .route("/v1/groups/{id}/workspace", get(workspace))
        .route("/v1/groups/{id}/files/download", get(download_file))
        // 文件系统 / 浏览器 / 终端 / Git 端点（files 子模块自包含路由）。
        .merge(routes::files::router())
        .merge(routes::changes::router())
        .merge(routes::files_search::router())
        // 文件外部打开（关联应用枚举 / 按应用打开）。
        .merge(routes::files_open::router())
        // 附件上传（web/Tauri 统一经此接口落盘）。
        .merge(routes::uploads::router())
        // 智能体头像上传与读取（落盘 <data_dir>/avatars/，AgentDef.avatar 存相对 URL）。
        .merge(routes::agent_avatars::router())
        // 宿主持信发布（ADR-001 D2）：发布 worktree 到 origin + 收据查询。
        .merge(routes::worktrees::router())
        .nest_service(
            "/v1/files/static",
            tower_http::services::ServeDir::new(&state.workspace_root),
        )
        .merge(acp_router);

    router
        // 登录门禁（用户级数据隔离阶段四，D4 fail-closed）：未登录时数据端点
        // 一律 401，仅放行 health / auth / 对外机器通道；置于 a2a_auth 之前，
        // 统一先过本地登录态判定。去进程级化 P2：校验通过后按登录 uid 构造
        // Identity（显式分区身份）注入请求 extensions，供数据端点提取。
        .route_layer(axum::middleware::from_fn_with_state(
            ava_server::middleware::GuardState {
                auth: Arc::clone(&state.auth),
                data_dir: state.data_dir.clone(),
            },
            login_guard,
        ))
        .route_layer(axum::middleware::from_fn(a2a_auth))
        .layer(axum::middleware::from_fn(origin_guard))
        .layer(
            tower_http::cors::CorsLayer::new()
                .allow_origin(tower_http::cors::Any)
                .allow_methods(tower_http::cors::Any)
                .allow_headers(tower_http::cors::Any),
        )
        // HTTP 请求级 trace：生成 `http.request` span（经 tracing 桥接到 OTel）。
        .layer(tower_http::trace::TraceLayer::new_for_http())
        .with_state(state)
}

// ---- 端点实现 ----

async fn health() -> Json<serde_json::Value> {
    Json(json!({ "status": "ok" }))
}

// ---- 网络沙箱装配（restricted 模式：本地代理 + WFP 强制转发）----

/// restricted 模式装配：启动本地 CONNECT 代理 + 安装 WFP restricted filter 套件，
/// 返回代理地址 `127.0.0.1:port`（供 shell 子进程注入 `HTTP_PROXY` 等 env）。
/// 代理按黑名单过滤：默认放行，仅拦截列入 `blocked_domains` 的域名。
#[cfg(target_os = "windows")]
async fn setup_restricted_proxy(blocked_domains: &[String]) -> Result<String, String> {
    use std::sync::Arc;

    // 1. 启动本地代理（OS 分配端口）。
    let proxy = Arc::new(
        ava_windows_sandbox::proxy::ConnectProxy::bind(0)
            .await
            .map_err(|e| format!("proxy bind failed: {e}"))?,
    );
    proxy.update_domains(blocked_domains);
    let port = proxy.local_port();
    let spawn_proxy = Arc::clone(&proxy);
    tokio::spawn(async move {
        loop {
            if spawn_proxy.serve_once().await.is_err() {
                break;
            }
        }
    });
    let addr = format!("127.0.0.1:{port}");
    tracing::info!(addr = %addr, domains = ?blocked_domains, "restricted network sandbox: local proxy started");

    // 2. 安装 WFP restricted filter（全 block + 放行代理端口）。
    //    按沙箱账号匹配；冒烟/未配置账号时回退 SYSTEM（需管理员权限）。
    let account = std::env::var("AVA_WFP_ACCOUNT").unwrap_or_else(|_| "SYSTEM".to_string());
    // SAFETY: 需要管理员权限；装配失败仅告警降级（代理启动但无 WFP 强制时，
    // 仅对显式走代理的命令生效）。
    match unsafe { ava_windows_sandbox::wfp::install_restricted_wfp_filters(&account, port) } {
        Ok(n) => tracing::info!(
            "restricted network sandbox: installed {n} WFP filters (account={account})"
        ),
        Err(e) => {
            tracing::warn!("restricted network sandbox: WFP install failed, proxy-only mode: {e}")
        }
    }

    Ok(addr)
}

/// isolated 模式装配：安装 WFP 标准 filter 套件（ICMP block；禁网语义）。
#[cfg(target_os = "windows")]
async fn setup_isolated_wfp() -> Result<usize, String> {
    let account = std::env::var("AVA_WFP_ACCOUNT").unwrap_or_else(|_| "SYSTEM".to_string());
    // SAFETY: 需要管理员权限；失败时调用方告警降级。
    unsafe { ava_windows_sandbox::wfp::install_session_wfp_filters(&account) }
        .map_err(|e| format!("WFP install failed: {e}"))
}
