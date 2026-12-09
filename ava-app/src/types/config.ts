export interface AppConfig {
  workspace?: string;
  name?: string;
  agent_id?: string;
  pinned_workspace_paths?: string[];
  hidden_workspace_paths?: string[];
  onboarding_completed?: boolean;
}

/** 审批档位（会话单选四档，对齐 codex `AskForApproval` 策略；plan 是工作流状态而非档位）。 */
export type ApprovalTier = "manual" | "auto" | "full" | "custom";

/** 工作流状态（与审批档位正交的轴；`plan` 为只读覆盖态，由 /plan 或 Agent 进入）。 */
export type WorkflowState = "normal" | "plan";

/** 规则内容模式（对齐后端 `Pattern`：shell 命令前缀 / 文件路径 glob）。 */
export type RulePattern =
  | { kind: "command"; value: string }
  | { kind: "path"; value: string };

/** 单条审批规则（对齐后端 `Rule`；tool 精确匹配工具名，pattern 缺省为全匹配）。 */
export interface PermissionRule {
  /** 工具名（如 WriteFile / Bash）。 */
  tool: string;
  /** 内容匹配模式（省略 = 该工具全部调用命中）。 */
  pattern?: RulePattern;
  /** 行为：allow 放行 / deny 拒绝（deny 优先于 allow 与任何审批档位）。 */
  behavior: "allow" | "deny";
}

/** 自定义（按规则）审批规则集（对齐后端 `SessionRuleSet`，按工作区落盘）。 */
export interface SessionRuleSet {
  /** 规则条目。 */
  rules: PermissionRule[];
  /** 风险等级覆盖：risk_level -> 是否需审批（如 "write" -> false 免审批）。 */
  risk_overrides: Record<string, boolean>;
}

/** 遥测（OTLP 导出）设置（镜像后端 app-settings.json 的 telemetry 分节）。 */
export interface TelemetrySettings {
  /** 是否启用遥测导出（保存后重启 Ava 生效）。 */
  enabled: boolean;
  /** OTLP 导出端点（无需带 /v1/traces 后缀，自动拼接）。 */
  otlp_endpoint: string;
  /** 自定义请求头（authorization 由密钥存储单独管理，不可在此设置）。 */
  otlp_headers: Record<string, string>;
  /** 采样率 0.0–1.0。 */
  sample_ratio: number;
  /** 认证值是否已配置（布尔回告，值本身不出服务端）。 */
  has_authorization?: boolean;
}

/** 沙箱网络隔离模式（对齐后端 sandbox 分节校验）。 */
export type SandboxNetworkMode = "none" | "isolated" | "restricted";

/** 沙箱设置（镜像后端 app-settings.json 的 sandbox 分节）。 */
export interface SandboxSettings {
  /** 网络隔离模式：none=无隔离（默认）/ isolated=禁网 / restricted=域名黑名单。 */
  network_mode: SandboxNetworkMode;
  /** 黑名单域名（仅 restricted 模式使用）。 */
  blocked_domains: string[];
}

