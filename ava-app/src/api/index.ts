// API 模块汇总导出。
// 各模块请求脚本按领域拆分在 api/ 下，统一在此 barrel 重新导出，
// 业务代码统一从 "../api" 导入，保持清晰结构的同时最小化改动。

export { api, httpBase, token, getSessionToken, setSessionToken } from "./client";
export { authApi } from "./auth";
export type { AuthUser, AuthResponse } from "./auth";
export { enterpriseApi } from "./enterprise";
export type { EnterpriseRegisterResult } from "./enterprise";
export type { AuthorityInfo, EnterpriseServerInfo } from "../types/enterprise";
export { sessionsApi } from "./sessions";
export type { SessionDto, MessageDto } from "./sessions";
export { changesApi } from "./changes";
export { approvalApi } from "./approvals";
export { questionApi } from "./questions";
export { settingsApi } from "./settings";
export { agentsApi } from "./agents";
export { skillsApi } from "./skills";
export { skillLearningApi } from "./skillLearning";
export type {
  SkillLearningStatus,
  ProjectStats,
  Instinct,
  InstinctEntry,
  Observation,
} from "./skillLearning";
export { pluginsApi } from "./plugins";
export type { PluginInfo } from "../types/plugin";
export { mcpApi } from "./mcp";
export { memoryApi } from "./memory";
export type { MemoryScope, MemoryType, MemoryHeaderDto, MemoryFileDto, MemoryListResponse } from "./memory";
export { modelsApi } from "./models";
export { workspacesApi } from "./workspaces";
export type { Workspace, WorkspaceDto } from "./workspaces";
export { creativeApi } from "./creative";
export type {
  CreativeProviderConfig,
  CreativeTask,
  CreativeDefaults,
  CreativeCanvasRecord,
  ModelEntry,
  ModelPrice,
  ModelKind,
  CreativeTaskType,
  AigcModel,
} from "./creative";
export { browserApi } from "./browser";
export type { BrowserDaemonStatus, BrowserCommandResult } from "./browser";
export { groupsApi } from "./groups";
export { notificationsApi } from "./notifications";
export type { NotificationListResponse } from "./notifications";
export { computerUseApi } from "./computerUse";
export type { ComputerUseSettings } from "./computerUse";
export { comfyApi } from "./comfy";
export type {
  ComfyConnection,
  ComfyTestResult,
  ComfyWorkflow,
  ComfyWorkflowParam,
  ComfyRefreshResult,
  ComfyRunResult,
} from "./comfy";
export { filesApi } from "./files";
export { worktreesApi } from "./worktrees";
export type {
  PublishRequest,
  PublishOutcome,
  ReceiptRejection,
  PublishReceipt,
  PublishReceiptListResponse,
} from "./worktrees";
export { welcomeApi } from "./welcome";
export { sttApi } from "./stt";
export type { WelcomeCard, WelcomeData, WelcomeResponse } from "../types/welcome";
export { goalApi } from "./goal";
export type { GoalSnapshot, GoalCommand, GoalPhase, GoalRef } from "../types/goal";
export type {
  FileEntry,
  FileListResponse,
  FileReadResponse,
  FileBase64Response,
  FileWriteResponse,
  FileRenameResponse,
} from "./files";
