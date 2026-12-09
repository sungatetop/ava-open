// 智能体编排类型定义 —— 镜像 ava-server::orchestration::model 的序列化契约。
// 枚举值与后端 serde(rename_all = "snake_case") 对齐；GraphProgress 为 camelCase。

/** 节点类型（后端 NodeType，snake_case）。 */
export type NodeType =
  | "start"
  | "llm"
  | "agent"
  | "router"
  | "join"
  | "end"
  | "knowledge_base"
  | "text_input"
  | "text_assign"
  | "image"
  | "file"
  | "assign"
  | "aggregator"
  | "human_input"
  | "loop"
  | "semantic_router"
  | "http"
  | "error"
  | "iteration"
  | "iteration_start"
  // 创作生成家族（与创作任务类型同名；每任务一个节点）。
  | "text_to_image"
  | "text_image_to_image"
  | "image_edit"
  | "text_to_video"
  | "text_image_to_video"
  | "reference_to_video"
  | "video_edit"
  | "voice_clone"
  | "text_to_speech"
  | "music_generation"
  | "speech_to_text"
  | "text_process"
  // ComfyUI 工作流执行节点（端口按所选工作流参数目录动态生成）。
  | "comfy_workflow";

/** 节点执行状态（与 creativeCanvas.NodeStatus 区分，避免 barrel 导出冲突）。 */
export type OrchestrationNodeStatus =
  | "pending"
  | "running"
  | "completed"
  | "failed"
  | "skipped"
  | "awaiting_input";

/** 节点类别：assign 注入 / process 处理 / sink 汇聚 / control 控制。 */
export type NodeKind = "assign" | "process" | "sink" | "control";

/** 端口数据类型。 */
export type PortDataType =
  | "string"
  | "string[]"
  | "int"
  | "float"
  | "boolean"
  | "object"
  | "array"
  | "file"
  | "image";

/** 端口优先级：primary 默认显示 / advanced 折叠（渐进式披露）。 */
export type PortPriority = "primary" | "advanced";

export interface Port {
  name: string;
  data_type: PortDataType;
  required: boolean;
  default_value?: unknown;
  description?: string | null;
  priority?: PortPriority | null;
}

export interface NodeMetadata {
  kind: NodeKind;
  inputs: Port[];
  outputs: Port[];
}

export interface Position {
  x: number;
  y: number;
}

/** 编排图节点（**定义态**，ReactFlow 节点由此转换；运行状态见 RunState）。 */
export interface OrchestrationNode {
  id: string;
  node_type: NodeType;
  label: string;
  config?: Record<string, unknown> | null;
  position: Position;
  metadata?: NodeMetadata | null;
  /** 迭代容器从属（对齐 Dify 子节点 parentId）：非空表示本节点在该 Iteration
   *  子图内（position 为容器内相对坐标）；容器外节点（含 Iteration 自身）恒缺省。 */
  parent_id?: string | null;
}

export interface OrchestrationEdge {
  id: string;
  source: string;
  target: string;
  label?: string | null;
  /** 输出端口（含 `__on_error__` 错误边与控制分支端口）。 */
  source_port?: string | null;
  /** 输入端口（数据流映射键名）。 */
  target_port?: string | null;
  /** Loop 合法回边标记（环检测豁免）。 */
  is_back_edge?: boolean | null;
}

export interface OrchestrationGraph {
  /** 图结构版本（后端破坏性演进迁移通道，当前恒为 1）。 */
  version: number;
  nodes: OrchestrationNode[];
  edges: OrchestrationEdge[];
  /** 图级环境变量（对齐 Dify workflow environment_variables；随图定义持久化）。 */
  environment_variables?: EnvVar[];
}

/** 图级环境变量（全节点可经 `{{#env.<name>#}}` 引用）。 */
export interface EnvVar {
  /** 变量名（须匹配 ^[A-Za-z_][A-Za-z0-9_]*$ 且图内唯一）。 */
  name: string;
  /** 变量值（明文常量，支持任意 JSON 值）。 */
  value: unknown;
}

/** 错误出边保留端口名：`Edge.source_port === ON_ERROR_PORT` 表示错误处理分支。 */
export const ON_ERROR_PORT = "__on_error__";

export type SessionStatus =
  | "idle"
  | "running"
  | "completed"
  | "failed"
  | "interrupted"
  | "partial_succeeded"
  | "awaiting_input";

export interface UsageStats {
  prompt_tokens: number;
  completion_tokens: number;
  total_tokens: number;
}

export interface OrchestrationSession {
  id: string;
  name: string;
  /** 编排用途描述（可选；Agent 发现/调用时判断用途）。 */
  description?: string | null;
  workspace_path: string;
  graph: OrchestrationGraph;
  status: SessionStatus;
  created_at: string;
  updated_at: string;
  total_usage: UsageStats;
  /** 发布信息（null/缺省 = 未发布；快照图在后端 published.json）。 */
  publish?: PublishInfo | null;
  /** 会话级会话变量（对齐 Dify conversation_variables：跨 run 存续，assign 写回）。 */
  conversation_variables?: Record<string, unknown>;
}

/** 发布元信息（对齐 Dify published 语义：invoke 一律运行发布快照）。 */
export interface PublishInfo {
  /** 发布版本（每次发布 +1，会话内单调）。 */
  version: number;
  /** 发布时间（RFC3339）。 */
  published_at: string;
  /** 输入模式（调用方据此渲染输入表单）。 */
  input_schema: StartVariableDef[];
  /** 发布说明（可选）。 */
  note?: string | null;
}

/** 发布快照（published.json / versions/<v>.json：不可变图 + 发布元信息）。 */
export interface PublishedSnapshot {
  publish: PublishInfo;
  graph: OrchestrationGraph;
}

/** 版本历史摘要（列表 DTO；图快照经 getVersion 按需读取）。 */
export interface VersionSummary {
  publish: PublishInfo;
  /** 快照图节点数。 */
  node_count: number;
  /** 快照图边数。 */
  edge_count: number;
}

/** 一次编排运行的运行态（与图定义分离；未出现的节点视为 pending）。 */
export interface RunState {
  run_id: string;
  status: SessionStatus;
  node_status: Record<string, OrchestrationNodeStatus>;
  node_errors: Record<string, string>;
  node_outputs: Record<string, unknown>;
  cache_versions: Record<string, string>;
  /** Loop 节点迭代计数：back 递增 / next 重置。 */
  iterations: Record<string, number>;
  usage: UsageStats;
  /** 节点执行耗时（毫秒）。 */
  node_durations_ms: Record<string, number>;
  /** 节点级 token 用量（按节点归因）。 */
  node_usage: Record<string, UsageStats>;
  started_at?: string | null;
  finished_at?: string | null;
}

/** 运行 journal 事件（append-only，`runs/<runId>/journal.jsonl`）。 */
export type RunJournalEvent =
  | { type: "node_started"; node_id: string; ts: string }
  | {
      type: "node_completed";
      node_id: string;
      ts: string;
      duration_ms: number;
      usage?: UsageStats | null;
    }
  | { type: "node_failed"; node_id: string; ts: string; error: string }
  | {
      type: "tool_call";
      node_id: string;
      ts: string;
      tool: string;
      /** started / finished */
      phase: string;
      status?: string | null;
    }
  | { type: "agent_delta"; node_id: string; seq: number; delta: string }
  | { type: "interaction_request"; node_id: string; ts: string; request: unknown }
  /** HITL：human_input 节点暂停等待用户提交（执行循环退出前落盘）。 */
  | {
      type: "human_input_requested";
      node_id: string;
      ts: string;
      prompt: string;
      fields: HumanField[];
    }
  /** HITL：用户提交表单（提交端点回填节点输出后落盘）。 */
  | {
      type: "human_input_submitted";
      node_id: string;
      ts: string;
      values: Record<string, unknown>;
    }
  /** 迭代容器单轮结束（round 从 0 起；completed / failed）。 */
  | {
      type: "iteration_round";
      node_id: string;
      ts: string;
      round: number;
      total: number;
      status: string;
    };

/** 运行摘要（列表 DTO，来自 state.json）。 */
export interface RunSummary {
  run_id: string;
  status: SessionStatus;
  started_at?: string | null;
  finished_at?: string | null;
  usage: UsageStats;
}

/** 运行详情（journal 回放 + 终态）。 */
export interface RunDetail {
  state: RunState;
  journal: RunJournalEvent[];
}

/** 会话摘要（列表视图 DTO）。 */
export interface SessionSummary {
  id: string;
  name: string;
  /** 编排用途描述（可选；工具发现/列表展示用）。 */
  description?: string | null;
  status: SessionStatus;
  node_count: number;
  edge_count: number;
  created_at: string;
  updated_at: string;
  agent_node_count: number;
  total_usage: UsageStats;
  /** 发布信息（null/缺省 = 未发布；列表徽标用）。 */
  publish?: PublishInfo | null;
}

/** 图级进度事件 payload（camelCase）。 */
export interface GraphProgress {
  sessionId: string;
  phase: "start" | "progress" | "end";
  status: SessionStatus;
  totalNodes: number;
  completedNodes: number;
  failedNodes: number;
  currentNodeId: string | null;
  message: string | null;
}

/** WS 推送事件：session/run_state 全量 + node 增量打补丁 + graph 进度 + Agent 流式。 */
export type OrchestrationEvent =
  | { kind: "session"; session: OrchestrationSession }
  | { kind: "run_state"; run: RunState }
  | { kind: "node_status"; node_id: string; status: OrchestrationNodeStatus; error?: string | null }
  | { kind: "node_result"; node_id: string; result: unknown }
  | { kind: "progress"; progress: GraphProgress }
  /** Agent 节点流式文本增量（节点卡实时预览；journal 同步落盘供回放）。 */
  | { kind: "node_delta"; node_id: string; seq: number; delta: string }
  /** Agent 节点工具调用实时事件（started 无 status / finished 携带结果状态）。 */
  | {
      kind: "node_tool_call";
      node_id: string;
      ts: string;
      tool: string;
      phase: string;
      status?: string | null;
    }
  /** HITL：human_input 节点等待用户提交（前端据此弹出内联表单卡片）。 */
  | {
      kind: "human_input_requested";
      run_id: string;
      node_id: string;
      prompt: string;
      fields: HumanField[];
    };

/** HITL 暂停待填表单（WS human_input_requested 维护；提交成功 / 新 run 开始时清除）。 */
export interface AwaitingInputState {
  runId: string;
  nodeId: string;
  prompt: string;
  fields: HumanField[];
}

/** 节点元数据端点返回项（node_type 为键的 map value）。 */
export interface NodeTypeMetadataEntry {
  node_type: NodeType;
  kind: NodeKind;
  inputs: Port[];
  outputs: Port[];
}

// ---------------------------------------------------------------------------
// 各节点类型配置（存于 Node.config）
// ---------------------------------------------------------------------------

export interface AgentNodeConfig {
  agent_id?: string;
  model_id?: string;
  prompt?: string;
  /** 系统提示词（对齐 Dify LLM 节点 role=system 项）。 */
  system_prompt?: string;
  /** 显式变量选择器（对齐 Dify VariableSelector）：variable 为占位符名，
   *  value_selector 为变量池取值路径 [node_id, var, ...attr]。 */
  variables?: AgentVariableSelector[];
  temperature?: number;
  max_tokens?: number;
  /** 内置工具白名单：缺省 = 默认面（全量减编排域高危工具），空数组 = 全禁。 */
  tools?: string[];
  /** MCP server 列表（Phase C 引擎消费；连线 mcp_selector 时连线值优先）。 */
  mcp_servers?: string[];
  enable_search?: boolean;
  skills?: string[];
  kb_ids?: string[];
  /** 声明式结构化输出（非空时注入合成工具 SubmitOutput，输出增 structured）。 */
  declared_outputs?: DeclaredOutputDef[];
}

/** Agent/LLM 显式变量选择器（对齐 Dify VariableSelector）。 */
export interface AgentVariableSelector {
  /** 模板内命名占位符（prompt 中以 {{variable}} 引用）。 */
  variable: string;
  /** 变量池取值路径 [node_id, var, ...attr]。 */
  value_selector: string[];
}

// ---------------------------------------------------------------------------
// 声明式结构化输出（对齐 Dify DeclaredOutputConfig；后端镜像 DeclaredOutputDef）
// ---------------------------------------------------------------------------

/** 输出类型（后端 OutputVarType，lowercase）。 */
export type OutputVarType = "string" | "number" | "boolean" | "object" | "array";

/** 逐输出失败动作（后端 OutputFailureAction，snake_case）。 */
export type OutputFailureAction = "stop" | "use_default" | "fail_branch";

/** 逐输出重试配置（≤10，后端 validate_graph 校验）。 */
export interface OutputRetryConfig {
  enabled?: boolean;
  max_retries?: number;
}

/** 逐输出失败策略（缺省/null = 全默认：不重试 + stop）。 */
export interface OutputFailureStrategy {
  retry?: OutputRetryConfig;
  on_failure?: OutputFailureAction;
  /** on_failure = "use_default" 时替换失败输出的值（必填，后端校验）。 */
  default_value?: unknown;
}

/** 节点结构化输出声明（LLM `output_schema` / Agent `declared_outputs` 共用条目）。 */
export interface DeclaredOutputDef {
  /** 输出名（^[A-Za-z_][A-Za-z0-9_]*$，节点内唯一）。 */
  name: string;
  type: OutputVarType;
  /** 输出说明（注入工具 schema description / prompt 指令）。 */
  description?: string;
  /** 是否必填（缺省 true，对齐 Dify）。 */
  required?: boolean;
  /** 失败策略（缺省 = stop）。 */
  failure?: OutputFailureStrategy;
}

/** LLM 节点配置（对齐 Dify LlmNode：Prompt + 单轮模型调用，无工具/无循环；
 *  模型与采样参数均在节点属性面板内嵌配置，无连线选择器）。 */
export interface LlmNodeConfig {
  model_id?: string;
  prompt?: string;
  system_prompt?: string;
  variables?: AgentVariableSelector[];
  temperature?: number;
  max_tokens?: number;
  /** 结构化输出声明（非空时 prompt 注入 JSON 输出指令，输出增 structured）。 */
  output_schema?: DeclaredOutputDef[];
}

/** Start 输入变量类型（后端镜像 StartVarType；本阶段仅 text/image）。
 *  对齐 Dify InputVarType（14 类）的有意收窄子集。 */
export type StartVarType = "text" | "image";

/** 入参注入目标（后端镜像 VarTarget）：发布时自动提取的输入节点参数，
 *  invoke 时覆盖式写入目标节点 config 字段（Start 显式变量无此字段）。 */
export interface VarTarget {
  kind: "config";
  node_id: string;
  field: string;
}

/** Start 节点输入变量声明（后端镜像 StartVariableDef）。 */
export interface StartVariableDef {
  /** 变量名（模板引用名，同 Dify variable）。 */
  name: string;
  /** 展示名。 */
  label?: string;
  /** 变量类型（text / image）。 */
  var_type: StartVarType;
  /** 是否必填（运行时缺失即 Start 节点失败）。 */
  required?: boolean;
  /** 变量说明。 */
  description?: string;
  /** 注入目标：有值 = 发布时自动提取的输入节点参数。 */
  target?: VarTarget;
}

/** Start 节点配置：content 为主文本输入（隐式文本变量 `content`）；
 *  variables 为输入变量声明（运行入参经 run/test-run body `inputs` 注入，
 *  image 传本地路径或路径数组）。 */
export interface StartNodeConfig {
  content?: string;
  variables?: StartVariableDef[];
}

/** End 节点输出变量声明（后端镜像 EndOutputDef，对齐 Dify End outputs）。 */
export interface EndOutputDef {
  /** 输出变量名（run 终态 structured 输出的键）。 */
  name: string;
  /** 变量池取值路径 [node_id, var, ...attr]。 */
  value_selector: string[];
  /** 输出说明。 */
  description?: string;
}

/** End 节点配置：声明 run 终态输出变量（空/缺省 = 无结构化输出）。 */
export interface EndNodeConfig {
  outputs?: EndOutputDef[];
}

/** 运行入参（run / test-run body 的 `inputs`；text 为字符串，image 为
 *  本地路径或路径数组）。 */
export type RunInputs = Record<string, string | string[]>;

export interface KnowledgeBaseNodeConfig {
  kb_id?: string;
}

export interface TextNodeConfig {
  content?: string;
}

export interface FileNodeConfig {
  file_path?: string;
}

export interface ImageNodeConfig {
  file_path?: string;
}

/** 创作生成家族节点配置（镜像后端 CreativeNodeConfig；9 字段全可选）。
 *  provider/model 缺省 = 任务类型默认配置；prompt 支持 `{{#node.var#}}` 模板。 */
export interface CreativeNodeConfig {
  /** 创作供应商 id（空 = 任务类型默认配置）。 */
  provider?: string;
  /** 生成模型名（text_process 为编排 LLM 模型，空 = 编排默认模型）。 */
  model?: string;
  /** 提示词/待处理文本（模板渲染优先于连线输入）。 */
  prompt?: string;
  /** 宽高比/分辨率（"1:1"/"16:9"/"720P"…，图像/视频类）。 */
  aspect_ratio?: string;
  /** 宽度（像素，图像类）。 */
  width?: number;
  /** 高度（像素，图像类）。 */
  height?: number;
  /** 时长（秒，视频/音乐类）。 */
  duration?: number;
  /** 音色（TTS）。 */
  voice?: string;
  /** 文本处理操作（summarize/translate/rewrite/expand/compress/format）。 */
  operation?: string;
}

/** 条件算子（对齐 Dify ComparisonOperator 常用子集，后端纯 Rust 求值）。 */
export type CondOp =
  | "contains"
  | "not_contains"
  | "starts_with"
  | "ends_with"
  | "equals"
  | "not_equals"
  | "is_empty"
  | "is_not_empty"
  | "gt"
  | "lt"
  | "gte"
  | "lte";

/** 组内条件汇聚逻辑（对齐 Dify if-else 条件组）。 */
export type GroupLogic = "and" | "or";

/** 单条条件：左值取变量池点号路径（`node.var.attr`），右值为常量。 */
export interface RouterCond {
  left_ref: string;
  operator: CondOp;
  right_value?: unknown;
}

/** 条件组：组内条件按 logic 汇聚（空组恒 false）。 */
export interface RouterGroup {
  logic: GroupLogic;
  conditions: RouterCond[];
}

/** 分支（if/elif 链一环）：id 即出边端口名（画布连线 sourceHandle 一一对应）。 */
export interface RouterBranch {
  id: string;
  name?: string;
  group: RouterGroup;
}

export interface RouterNodeConfig {
  /** 分支链按序求值，首个命中分支端口激活；全不中走 ELSE。 */
  branches: RouterBranch[];
}

export interface SemanticBranch {
  id: string;
  intent: string;
}

export interface SemanticRouterConfig {
  model_id?: string;
  prompt?: string;
  branches: SemanticBranch[];
}

export interface LoopNodeConfig {
  max_retries: number;
  condition: string;
}

export interface JoinNodeConfig {
  strategy: "wait_all" | "wait_any";
}

/** 变量聚合节点配置（对齐 Dify variable-aggregator）：每项为变量池取值路径
 *  `[node_id, var, ...attr]`，执行按数组顺序取首个非 Null 值输出为 `output`。 */
export interface AggregatorNodeConfig {
  sources?: string[][];
}

// ---------------------------------------------------------------------------
// 迭代（对齐 Dify ITERATION；后端镜像 IterationNodeConfig）
// ---------------------------------------------------------------------------

/** 迭代节点每轮错误处理模式（后端 IterationErrorMode，kebab-case）。 */
export type IterationErrorMode =
  | "terminated"
  | "continue-on-error"
  | "remove-abnormal-output";

/** 迭代容器节点配置。路径均为变量池点号路径（`node.var.attr`，不带花括号）：
 *  iterator_path 在主池解析（数组来源）；output_selector 在每轮子图池解析
 *  （可引用容器子节点输出）。 */
export interface IterationNodeConfig {
  /** 迭代输入数组来源路径（如 `start.items`）；缺省/非数组按节点失败处理。 */
  iterator_path?: string;
  /** 每轮输出取值路径（如容器内 `agent_1.text`）；缺省取 Null 占位。 */
  output_selector?: string;
  /** 并行模式（默认顺序逐轮）。 */
  is_parallel?: boolean;
  /** 并行上限（1..=100，默认 10）。 */
  parallel_nums?: number;
  /** 每轮错误处理模式（默认 terminated）。 */
  error_handle_mode?: IterationErrorMode;
  /** 每轮输出为数组时拍平一层（默认 true）。 */
  flatten_output?: boolean;
}

export interface HttpNodeConfig {
  url?: string;
  method?: string;
  headers?: Record<string, string>;
  body?: unknown;
  timeout_ms?: number;
}

// ---------------------------------------------------------------------------
// 人工输入（HITL，对齐 Dify human_input；后端镜像 HumanInputConfig）
// ---------------------------------------------------------------------------

/** HITL 表单字段类型（paragraph 多行文本 / select 单选下拉）。 */
export type HumanFieldType = "paragraph" | "select";

/** HITL 表单字段定义（提交 values 的 key 为 field.key，节点输出 `{fields: values}`）。 */
export interface HumanField {
  /** 字段键（提交 values 的 key，输出后供模板引用）。 */
  key: string;
  /** 显示名。 */
  label: string;
  /** 字段类型。 */
  field_type: HumanFieldType;
  /** Select 类型的候选值（Paragraph 忽略）。 */
  options?: string[];
  /** 是否必填（提交端点校验）。 */
  required?: boolean;
  /** 默认值（可选）。 */
  default?: string | null;
}

/** 人工输入节点配置：prompt 支持模板引用（`{{#node.var#}}`）。 */
export interface HumanInputNodeConfig {
  prompt?: string;
  fields?: HumanField[];
}

export interface ErrorNodeConfig {
  message?: string;
}

/** 工具调用轨迹（node_tool_call 事件 / journal tool_call 回放共用）。 */
export interface NodeToolTrace {
  ts: string;
  tool: string;
  /** started / finished */
  phase: string;
  status?: string | null;
}

/** Agent 节点流式预览缓冲（nodeStreams；运行中实时累积，新 run 开始时清空）。 */
export interface NodeStreamState {
  /** 已收到的流式文本（delta 按序拼接）。 */
  text: string;
  /** 已收到的最大 seq。 */
  seq: number;
  /** 工具调用轨迹（按到达顺序，尾部截断保留最近若干条）。 */
  tools: NodeToolTrace[];
}

/** ReactFlow 画布节点 data（定义态 + 运行态合并视图，由视图层从 RunState 打补丁）。 */
export interface FlowNodeData extends Record<string, unknown> {
  label: string;
  type: NodeType;
  status?: OrchestrationNodeStatus;
  config?: Record<string, unknown> | null;
  result?: unknown;
  error?: string | null;
  /** Loop 节点迭代计数（RunState.iterations）。 */
  iteration?: number;
  /** 节点执行耗时（毫秒，RunState.node_durations_ms）。 */
  duration_ms?: number;
  /** 节点级 token 用量（RunState.node_usage）。 */
  usage?: UsageStats;
}
