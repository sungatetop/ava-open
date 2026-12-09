// 工具名统一映射源 — 「引擎工具名 → 中文文案」的单一事实来源。
//
// 维护约定：
// - 后端（ava-toolkit / ava-server / ava-agents / ava-memory / ava-mcp 等）注册的
//   工具名在此登记中文短语；未登记名走 humanizeTool 的兜底规则
//   （deferred 解包 → MCP 前缀解析 → TOOL_LABELS → 原名展示）。
// - 各处按名字分类的工具集合（子代理 / shell / 截图 / 创作 / 导航 / 文件等）
//   统一收口到本文件，避免多文件各自维护导致漂移。
// - **工具名统一 PascalCase**（对齐后端注册名，唯一例外：ava-computer 实际注册的
//   `computer`）；不收录任何历史遗留别名（旧会话中不存在的名字无需兼容）。

/** 人类可读的工具动作短语：pre 主体 + obj 高亮宾语 + post 后缀。 */
export interface ToolPhrase {
  pre: string;
  obj: string;
  post: string;
}

/**
 * 全量「工具名 → 中文动作短语」登记表（无宾语部分）。
 * 带宾语提取的工具（文件路径 / 命令 / 查询词等）在 humanizeTool 的显式
 * case 中拼装 obj，本表同时登记其短语供其他消费方（如审批卡）复用。
 */
export const TOOL_LABELS: Record<string, string> = {
  // ── 文件与检索（ava-toolkit files.rs / search.rs）──
  ReadFile: "读取文件",
  WriteFile: "写入文件",
  EditFile: "编辑文件",
  ListDir: "浏览目录",
  Glob: "搜索文件",
  Grep: "搜索代码",

  // ── shell（ava-toolkit shell.rs，按平台名二选一注册）──
  PowerShell: "运行命令",
  Bash: "运行命令",
  BackgroundShell: "后台运行命令",

  // ── 任务与计划（ava-toolkit todo.rs / interaction.rs / plan.rs）──
  TodoWrite: "更新任务清单",
  Present: "交付文件",
  AskUserQuestion: "询问用户",
  EnterPlanMode: "进入规划模式",
  ProposePlan: "提交计划",

  // ── 工作流（ava-server workflow/tool.rs）──
  WorkflowRun: "启动工作流",
  WorkflowSave: "创建工作流",

  // ── PDF（ava-toolkit pdf.rs）──
  PdfGetInfo: "读取 PDF 信息",
  PdfRead: "读取 PDF",
  PdfToMarkdown: "转换 PDF 为 Markdown",

  // ── 网络（ava-toolkit web.rs / web_search.rs、ava-server web_search_tool.rs）──
  WebFetch: "抓取网页",
  WebSearch: "联网搜索",
  BingSearch: "联网搜索（Bing）",
  BraveSearch: "联网搜索（Brave）",
  DuckDuckGoSearch: "联网搜索（DuckDuckGo）",
  SearxngSearch: "联网搜索（SearXNG）",
  TavilySearch: "联网搜索（Tavily）",

  // ── 视觉（ava-toolkit vision.rs / view_image.rs）──
  AnalyzeImage: "分析图片",
  ViewImage: "查看图片",

  // ── 元工具（与联网搜索区分：检索/建议/代执行延迟池中的工具）──
  ToolSearch: "检索可用工具",
  ToolSuggest: "推荐工具",
  ExecuteDeferredTool: "调用工具",

  // ── 子智能体与专家（ava-toolkit agents/）──
  SpawnAgent: "派发子智能体",
  Worker: "启动后台 worker",
  TaskStatus: "查询后台任务",
  DelegateToExpert: "委派领域专家",
  ListExpertAgents: "查看专家列表",
  SearchExpertAgents: "搜索领域专家",
  CreateExpertAgent: "创建领域专家",

  // ── 目录 / 工作树 / 记忆 / 目标 ──
  RequestDirectory: "申请目录访问",
  EnterWorktree: "进入工作树",
  ExitWorktree: "退出工作树",
  SaveMemory: "保存记忆",
  RecallMemory: "回忆记忆",
  ListMemories: "查看记忆列表",
  ReadMemory: "读取记忆",
  UpdateMemory: "更新记忆",
  DeleteMemory: "删除记忆",
  memory_search: "搜索记忆",
  GetGoal: "读取目标",
  CreateGoal: "创建目标",
  UpdateGoal: "更新目标",
  GetContextRemaining: "查看上下文余量",
  NewContext: "开启新上下文",

  // ── 会话检索（ava-server session_query.rs）──
  session_search: "搜索历史会话",
  session_read: "读取历史会话",

  // ── 智能体编排（ava-server orchestration/tool.rs）──
  OrchestrationRun: "调用智能体编排",

  // ── 技能（ava-skills tool.rs）──
  Skill: "调用技能",

  // ── computer-use（ava-computer）──
  ComputerUse: "操控电脑",
  computer: "操控电脑",
  UiSnapshot: "读取界面元素",
  UiAction: "操作界面元素",

  // ── 浏览器控制（ava-server browser_control_tools.rs）──
  BrowserControlStatus: "浏览器控制 · 查看状态",
  BrowserControlNavigate: "浏览器控制 · 打开网页",
  BrowserControlExec: "浏览器控制 · 执行脚本",
  BrowserControlTabsList: "浏览器控制 · 查看标签页",
  BrowserControlTabsCreate: "浏览器控制 · 新建标签页",
  BrowserControlTabsClose: "浏览器控制 · 关闭标签页",
  BrowserControlTabsActivate: "浏览器控制 · 切换标签页",
  BrowserControlScreenshot: "浏览器控制 · 截图",
  BrowserControlCdp: "浏览器控制 · 发送 CDP 指令",
  BrowserControlInsertText: "浏览器控制 · 输入文本",
  BrowserControlSetFileInput: "浏览器控制 · 填充文件输入",
  BrowserControlAccessibility: "浏览器控制 · 读取页面结构",
  BrowserControlNetworkCapture: "浏览器控制 · 捕获网络请求",
  BrowserControlCloseWindow: "浏览器控制 · 关闭窗口",

  // ── 内置浏览器（ava-server builtin_browser_tools.rs）──
  BuiltinBrowserOpen: "内置浏览器 · 打开页面",
  BuiltinBrowserCloseTab: "内置浏览器 · 关闭标签页",
  BuiltinBrowserListTabs: "内置浏览器 · 查看标签页",
  BuiltinBrowserGetSnapshot: "内置浏览器 · 获取页面快照",
  BuiltinBrowserScreenshot: "内置浏览器 · 截图",
  BuiltinBrowserClick: "内置浏览器 · 点击元素",
  BuiltinBrowserInput: "内置浏览器 · 输入内容",
  BuiltinBrowserPress: "内置浏览器 · 按下按键",
  BuiltinBrowserHover: "内置浏览器 · 悬停元素",
  BuiltinBrowserSelect: "内置浏览器 · 选择选项",
  BuiltinBrowserScroll: "内置浏览器 · 滚动页面",
  BuiltinBrowserWaitForSelector: "内置浏览器 · 等待元素",
  BuiltinBrowserGetAttribute: "内置浏览器 · 读取属性",
  BuiltinBrowserGetText: "内置浏览器 · 读取文本",
  BuiltinBrowserReload: "内置浏览器 · 刷新页面",
  BuiltinBrowserGoBack: "内置浏览器 · 后退",
  BuiltinBrowserGoForward: "内置浏览器 · 前进",
  BuiltinBrowserExec: "内置浏览器 · 执行脚本",

  // ── 创作生成（ava-server creative_tools.rs）──
  TextToImage: "生成图片",
  ImageToImage: "图片生图",
  ImageEdit: "编辑图片",
  TextToVideo: "生成视频",
  ImageToVideo: "图片转视频",
  ReferenceToVideo: "参考图生成视频",
  VideoEdit: "编辑视频",
  VideoToVideo: "视频转视频",
  VoiceClone: "克隆音色",
  TextToSpeech: "语音合成",
  SpeechToText: "语音识别",
  MusicGeneration: "生成音乐",

  // ── 语音产出（ava-server tts_tools.rs）──
  speak: "合成语音",

  // ── 欢迎页（ava-server welcome/）──
  welcome_generate: "更新欢迎页",
  welcome_query: "读取欢迎页信息",

  // ── 群聊（ava-server group_tools.rs）──
  SendGroupMessage: "发送群消息",
  ListGroupMembers: "查看群成员",
  QueryGroupMessages: "查询群消息",
  UploadGroupFile: "上传群文件",
  DownloadGroupFile: "下载群文件",
  ListGroupFiles: "查看群文件",

  // ── 频道（ava-server channel_tools.rs）──
  ChannelSend: "发送频道消息",
  ChannelInfo: "查看频道信息",

  // ── 智能体团队（ava-server agent_team/tools.rs）──
  TeamTaskCreate: "创建团队任务",
  TeamTaskList: "查看团队任务",
  TeamTaskClaim: "认领团队任务",
  TeamTaskUpdate: "更新团队任务",
  TeamTaskReview: "评审团队任务",
  TeamTaskPlanWrite: "编写团队计划",
  ConsensusDraftWrite: "撰写共识草案",
  ConsensusRead: "读取共识",
  ConsensusReview: "评审共识",
  ConsensusConclude: "形成共识结论",

  // ── 沙箱升级（ava-server bridges/approval.rs HostSandboxEscalator）──
  SandboxEscalation: "沙箱拒绝命令审批",

  // ── 团队协作（ava-agents team.rs / message.rs）──
  Teammate: "协作队友",
  TeamStatus: "查看团队状态",
  SendMessage: "发送消息",
  Inbox: "查收消息",
  TeamSendMessage: "发送团队消息",
  TeamMessageRead: "读取团队消息",

  // ── 插件（ava-server plugins/tools.rs）──
  ListAvailablePlugins: "查看可用插件",
  InstallPlugin: "安装插件",

  // ── MCP 服务器管理（ava-server mcp_tools.rs）──
  ListMcpServers: "查看 MCP 服务器",
  AddMcpServer: "添加 MCP 服务器",
  SetMcpServerEnabled: "启停 MCP 服务器",

  // ── A2A 协作（ava-server a2a/call.rs、square.rs）──
  A2aListInstances: "查看 A2A 实例",
  A2aCall: "调用 A2A 智能体",
  A2aCreateTopic: "发布 A2A 话题",
  A2aGetTopic: "读取 A2A 话题",
  A2aListTopics: "查看 A2A 话题",
  A2aSearchTopics: "搜索 A2A 话题",
  A2aAddComment: "评论 A2A 话题",
  A2aListComments: "查看 A2A 评论",
  A2aUploadResource: "上传 A2A 资源",
  A2aListResources: "查看 A2A 资源",
  A2aDownloadResource: "下载 A2A 资源",

  // ── ComfyUI（ava-server comfy_tools.rs）──
  comfy_list_workflows: "查看 ComfyUI 工作流目录",
  comfy_get_workflow: "查看 ComfyUI 工作流参数",
  comfy_run_workflow: "执行 ComfyUI 工作流",
};

// ─────────────────────────────────────────────────────────────
// 按名字分类的工具集合（收口自 chatEventApplier / ToolDetail /
// sessionWorkExtractor / artifactExtractor，消费方从本文件导入）。
// ─────────────────────────────────────────────────────────────

/** 子智能体委派工具（与引擎 emit_subagent_start_if_needed / 后端 is_subagent_tool 一致）。 */
export const SUBAGENT_TOOLS = new Set(["SpawnAgent", "Worker", "DelegateToExpert"]);

/** 会变更工作区文件的引擎工具名：执行成功后触发 Canvas 文件树刷新。 */
export const FILE_MUTATING_TOOLS = new Set(["WriteFile", "EditFile"]);

/** shell 类工具：Windows 为 PowerShell，Unix 为 Bash。 */
export const SHELL_TOOLS = new Set(["PowerShell", "Bash"]);

/** 截图类工具（对齐后端实际注册名：ava-computer 的 computer / ComputerUse）。 */
export const SCREENSHOT_TOOLS = new Set([
  "computer",
  "ComputerUse",
  "BrowserControlScreenshot",
  "BuiltinBrowserScreenshot",
]);

/** 创作生成类工具：渲染 CreativeProgressCard 三态卡片（worklog/ToolDetail）。 */
export const CREATIVE_TOOLS = new Set([
  "TextToImage",
  "ImageToImage",
  "TextToVideo",
  "ImageToVideo",
  "TextToSpeech",
  "SpeechToText",
  "ImageEdit",
  "VoiceClone",
  "MusicGeneration",
  "ReferenceToVideo",
  "VideoEdit",
  "VideoToVideo",
]);

/** ComfyUI 工具（deferred 池）：渲染 ComfyResultCard（worklog/ToolDetail）。 */
export const COMFY_TOOLS = new Set(["comfy_list_workflows", "comfy_get_workflow", "comfy_run_workflow"]);

/** 会触发网页导航/访问的工具（utils/sessionWorkExtractor）。 */
export const NAVIGATION_TOOLS = new Set([
  "BuiltinBrowserOpen",
  "BrowserControlNavigate",
  "WebFetch",
  "WebSearch",
]);

/** 会访问工作区文件的工具（utils/sessionWorkExtractor）。 */
export const FILE_TOOLS = new Set([
  "ReadFile",
  "WriteFile",
  "EditFile",
  "ListDir",
]);

/** 参与同族连续聚合的文件工具（worklog/ToolStepGroup）：工具名 → 聚合族与单项文案。
 *  仅收录后端注册的 PascalCase 工具名（历史遗留别名不参与聚合），且折叠行形态为
 *  「动词 + 文件路径」；同族连续出现 ≥2 条时聚合为一行「<verb> N <noun>」摘要，
 *  单条仍按普通步骤行渲染。 */
export const FILE_TOOL_GROUPS: Record<string, { family: string; verb: string; noun: string }> = {
  ReadFile: { family: "read", verb: "已读取", noun: "个文件" },
  ViewImage: { family: "view-image", verb: "已查看", noun: "张图片" },
  AnalyzeImage: { family: "analyze-image", verb: "已分析", noun: "张图片" },
  WriteFile: { family: "write", verb: "已写入", noun: "个文件" },
  EditFile: { family: "write", verb: "已编辑", noun: "个文件" },
};

// ─────────────────────────────────────────────────────────────
// 名称解析与人性化渲染。
// ─────────────────────────────────────────────────────────────

/** MCP 动态工具名 mcp__<server>__<tool> → { server, tool }；非 MCP 名返回 null。 */
export function parseMcpToolName(name: string): { server: string; tool: string } | null {
  if (!name.startsWith("mcp__")) return null;
  const rest = name.slice("mcp__".length);
  const idx = rest.indexOf("__");
  if (idx <= 0) return null;
  return { server: rest.slice(0, idx), tool: rest.slice(idx + 2) };
}

function phrase(pre: string, obj: string, post = ""): ToolPhrase {
  return { pre, obj, post };
}

/** 从工具调用参数提取文件路径（path / file_path / image_path），无则空串。 */
export function toolArgPath(args?: Record<string, unknown>): string {
  if (!args) return "";
  const v = args.path ?? args.file_path ?? args.image_path;
  return typeof v === "string" ? v.trim() : "";
}

/**
 * 工具名 → 中文人性化句（对齐用户偏好：不暴露英文函数名）。
 * 渲染顺序：deferred 代理解包 → MCP 名解析 → 带宾语工具 → 登记表 → 兜底。
 */
export function humanizeTool(name: string, args?: Record<string, unknown>): ToolPhrase {
  const path = (k: string) => (args && typeof args[k] === "string" ? (args[k] as string) : "");
  const command = path("command") || path("description");
  const pattern = path("pattern") || path("query") || path("information_request");
  const label = path("label") || path("agent_type") || path("subagentType");

  // 延迟池代理：从参数解包真实工具名递归渲染（对齐 ToolDetail 的 effectiveToolName）。
  if (name === "ExecuteDeferredTool") {
    const real = path("tool_name");
    if (real) {
      const innerArgs =
        args?.params && typeof args.params === "object"
          ? (args.params as Record<string, unknown>)
          : undefined;
      return humanizeTool(real, innerArgs);
    }
    return phrase("调用工具", "");
  }

  // MCP 动态工具：mcp__<server>__<tool> → 调用 MCP 工具 server / tool。
  const mcp = parseMcpToolName(name);
  if (mcp) return phrase("调用 MCP 工具 ", `${mcp.server} / ${mcp.tool}`);

  switch (name) {
    // ── 技能与子智能体 ──
    case "Skill":
      // args: { skill: "<技能名>" } → "调用技能 <技能名>"。
      return phrase("调用技能 ", path("skill"));
    case "SpawnAgent": {
      // 参数结构为拍平单任务 {prompt, subagentType}（并行由同批多次调用实现）。
      const type = (typeof args?.subagentType === "string" ? args.subagentType : "") || label;
      return phrase("派发子智能体 ", type);
    }
    case "DelegateToExpert":
      return phrase("委派领域专家 ", label);
    case "Worker":
      return phrase("启动后台 worker", "");
    case "WorkflowRun":
      return phrase("启动工作流 ", path("named"));
    case "WorkflowSave": {
      const program = args?.program as Record<string, unknown> | undefined;
      return phrase("创建工作流 ", typeof program?.name === "string" ? program.name : "");
    }

    // ── 文件 ──
    case "ReadFile":
      return phrase("读取 ", path("path") || path("file_path") || pattern);
    case "ViewImage":
      return phrase("查看图片 ", path("path") || path("file_path"));
    case "AnalyzeImage":
      return phrase("分析图片 ", path("image_path") || path("path") || path("file_path"));
    case "ListDir":
      return phrase("浏览目录 ", path("path"));
    case "WriteFile":
    case "EditFile":
      return phrase("写入 ", path("path") || path("file_path"));
    case "Present": {
      // args: { files: [{ path, description? }] } → "交付 a.md 等 2 个文件"。
      const files = Array.isArray(args?.files)
        ? (args?.files as Array<{ path?: unknown }>)
        : [];
      const first = files.find((f) => typeof f?.path === "string")?.path as string | undefined;
      const name = first ? first.split(/[\\/]/).pop() || first : "";
      const more = files.length > 1 ? ` 等 ${files.length} 个文件` : "";
      return phrase("交付 ", name ? `${name}${more}` : "");
    }

    // ── shell（实际注册名为 PowerShell/Bash，按平台二选一）──
    case "PowerShell":
    case "Bash":
    case "BackgroundShell":
      return phrase("运行 ", command, args?.description ? ` — ${args.description}` : "");

    // ── 检索（联网搜索与工具检索分开表述）──
    case "Glob":
    case "Grep":
      return phrase("搜索 ", pattern);
    case "WebFetch":
      return phrase("抓取网页 ", path("url"));
    case "WebSearch":
    case "BingSearch":
    case "BraveSearch":
    case "DuckDuckGoSearch":
    case "SearxngSearch":
    case "TavilySearch":
      return phrase("联网搜索 ", pattern);
    case "ToolSearch":
      return phrase("检索可用工具 ", pattern);

    // ── ComfyUI（工作流名作宾语）──
    case "comfy_run_workflow":
      return phrase("执行 ComfyUI 工作流 ", path("workflow"));
    case "comfy_get_workflow":
      return phrase("查看 ComfyUI 工作流参数 ", path("workflow"));
    case "comfy_list_workflows":
      return phrase("查看 ComfyUI 工作流目录", "");

    // ── 记忆（ava-harness memory/tool.rs：filename / query 作宾语）──
    case "ReadMemory":
      return phrase("读取记忆 ", path("filename"));
    case "UpdateMemory":
      return phrase("更新记忆 ", path("filename"));
    case "DeleteMemory":
      return phrase("删除记忆 ", path("filename"));
    case "memory_search":
      return phrase("搜索记忆 ", path("query"));

    // ── 历史会话检索（ava-server session_query.rs）──
    case "session_search":
      return phrase("搜索历史会话 ", path("query"));

    // ── computer-use（UIA 语义化桌面操作，仅 Windows 注册）──
    case "UiSnapshot":
      // args: { window_title?, target? } → "读取界面元素 计算器"。
      return phrase("读取界面元素 ", path("window_title") || path("target") || "desktop");
    case "UiAction": {
      // args: { action, ref } → "操作界面元素 click ref=3"。
      const action = path("action");
      const ref = args && typeof args.ref === "number" ? ` ref=${args.ref}` : "";
      return phrase("操作界面元素 ", action ? `${action}${ref}` : "");
    }

    default: {
      // 登记表命中：纯短语渲染。
      const known = TOOL_LABELS[name];
      if (known) return phrase(known, "");
      // 子智能体：label 优先（团队场景 toolName 为子代理类型名）。
      if (label) return phrase("派子智能体去 ", label);
      return phrase("执行 ", name);
    }
  }
}

/** 子智能体委派工具 → 分支内嵌消息的发送者兜底文案。 */
export function subagentLabel(name: string): string {
  switch (name) {
    case "SpawnAgent":
      return "子智能体任务";
    case "Worker":
      return "后台 worker";
    case "DelegateToExpert":
      return "领域专家委派";
    default:
      return name;
  }
}

/**
 * 审批卡场景的工具描述：已登记 / MCP 可解析的工具返回中文短语
 * （如「运行 npm install」），未登记名返回 null（调用方回退展示原始名，便于排障）。
 */
export function describeToolForApproval(
  name: string,
  args?: Record<string, unknown>,
): string | null {
  if (!name) return null;
  const mcp = parseMcpToolName(name);
  if (mcp) return `调用 MCP 工具 ${mcp.server} / ${mcp.tool}`;
  const known = Boolean(TOOL_LABELS[name]);
  if (!known) return null;
  const { pre, obj, post } = humanizeTool(name, args);
  return (obj ? `${pre}${obj}${post}` : TOOL_LABELS[name]).trim();
}
