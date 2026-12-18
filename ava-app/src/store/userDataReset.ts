/**
 * 登出/切号时的用户数据集中清理（用户级数据隔离阶段四 + UX 报告 P0-1）。
 *
 * AppShell 卸载重挂会重拉大部分页面数据，但 zustand store 是模块级单例，
 * 不随组件卸载重置；若不同步清空，重登前首帧会闪现上一账号的会话/通知等
 * 内容，拉取失败时更会持续显示旧数据。此模块在登出成功后集中置空各 store
 * 的用户数据字段。
 *
 * localStorage 用户态泄漏（UX 报告缺陷 ①）：butler 产物清单、会话草稿、
 * 默认工作区等键以字符串直存 localStorage，不随 AVA_HOME 数据目录或账号
 * 切换而隔离。治理手段有二：
 * 1. `wipeUserLocalStorage()`：登出时清空全部用户态键（含历史遗留键）。
 * 2. `syncEnvAnchor(dataDir, userId)`：init 恢复登录/登录注册成功时校验
 *    (data_dir, user_id) 环境锚点，不匹配即判定为其它数据目录/其它账号的
 *    残留，整库清空（应用启动兜底，覆盖崩溃残留与数据目录切换场景）。
 *
 * 保留项（机器级 / 连接态，跨账号共享，不属于任何账号的用户数据）：
 * - chatStore 全局偏好（reasoningEffort、lastAgentType，localStorage 持久化）
 * - orchestrationStore.nodeMetadata（节点类型元数据，后端权威源的机器级缓存）
 * - butlerStore 连接态（panelVisible / connected，由壳与事件连接维护）
 * - creativeStore.taskDefaults（任务类型级默认结构配置）
 * - modelCatalogStore.policy（undefined = 未配置，非账号数据）
 * - 主题 / 聊天排版 / 工作面板 tab / 悬浮窗几何等纯 UI 机器级偏好
 * - onboarding.records：以 user_id 为键的多账号记录映射，无跨账号展示风险
 */
import { BUTLER_PRESENTED_STORAGE_KEY, useButlerStore } from "./butlerStore";
import { useCanvasStore } from "./canvasStore";
import { useChatStore } from "./chatStore";
import { useConfigStore } from "./configStore";
import { useCreativeStore } from "./creativeStore";
import { useGoalStore } from "./goalStore";
import { useGroupStore } from "./groupStore";
import { useModelCatalogStore } from "./modelCatalogStore";
import { useNotificationStore } from "./notificationStore";
import { useOrchestrationStore } from "./orchestrationStore";
import { useQuickCommandStore } from "./quickCommandStore";
import { useWorkflowStore } from "./workflowStore";

/** 环境锚点键：(数据目录, 用户 id) 归属记录；锚点不匹配即清库（见 syncEnvAnchor）。 */
const ENV_ANCHOR_KEY = "ava.env.anchor";

interface EnvAnchor {
  dataDir: string;
  userId: string;
}

/** 清空全部用户态 localStorage 键（登出 / 环境锚点不匹配时执行）。
 *
 * 内存态同步交给 resetUserDataStores()；两者成对调用保证 store 与
 * localStorage 一致（登录不刷新页面，模块级单例不会重新水合）。
 */
export function wipeUserLocalStorage(): void {
  // 前缀清扫：会话草稿（ava.draft.<draftKey>，键名含会话 id，需枚举逐个删除）。
  for (let i = localStorage.length - 1; i >= 0; i -= 1) {
    const key = localStorage.key(i);
    if (key && key.startsWith("ava.draft.")) localStorage.removeItem(key);
  }
  // 单键清理：butler 产物清单（跨数据目录泄漏的直接来源）+ 用户默认工作区 +
  // 历史遗留键（旧版本已写入、当前源码不再读写，清扫防止永久残留）。
  for (const key of [
    BUTLER_PRESENTED_STORAGE_KEY,
    "ava.user.workspace",
    "ava.user.preferences",
    "ava.current.model",
    "ava.butler.workbenchOpen",
    "ava.team.colleagues",
  ]) {
    localStorage.removeItem(key);
  }
}

/**
 * 环境锚点校验（init 恢复登录 / 本地与企业登录注册成功后调用）。
 * 锚点缺失或 (data_dir, user_id) 任一字段不匹配时，判定 localStorage 中为
 * 其它数据目录/其它账号的残留：清空用户态键 + 重置内存态，并写入新锚点。
 */
export function syncEnvAnchor(dataDir: string, userId: string): void {
  let anchor: EnvAnchor | null = null;
  try {
    const raw = localStorage.getItem(ENV_ANCHOR_KEY);
    anchor = raw ? (JSON.parse(raw) as EnvAnchor) : null;
  } catch {
    anchor = null;
  }
  if (anchor?.dataDir === dataDir && anchor?.userId === userId) return;
  wipeUserLocalStorage();
  resetUserDataStores();
  try {
    localStorage.setItem(ENV_ANCHOR_KEY, JSON.stringify({ dataDir, userId }));
  } catch (err) {
    console.debug("[userDataReset] 环境锚点写入失败:", err);
  }
}

/** 登出/切号成功后清空所有用户数据态（内存 + 用户态 localStorage 键）。 */
export function resetUserDataStores(): void {
  useChatStore.getState().clearUserData();
  useNotificationStore.setState({ items: [], unread: 0, syncSince: null, disabled: false });
  useQuickCommandStore.setState({ items: [], status: "idle", error: null });
  useOrchestrationStore.setState({
    sessions: [],
    currentSession: null,
    runState: null,
    runs: [],
    graphProgress: null,
    nodeStreams: {},
    awaitingInput: null,
    isLoading: false,
    error: null,
  });
  useWorkflowStore.setState({ runs: {}, named: [], isLoading: false, error: null });
  useButlerStore.setState({
    butlerSessionId: null,
    discovered: false,
    inbox: [],
    unread: 0,
    conversationUnread: 0,
    busyProjection: false,
    settings: null,
    conversation: [],
    conversationHasMore: false,
    conversationLoadingMore: false,
    // 工作台投影：产物清单（含 localStorage 持久化键，见 wipeUserLocalStorage）、
    // 台账、运行态、会话标题随账号/数据目录一并清空。
    presented: [],
    roster: null,
    runningIds: [],
    sessionTitles: {},
    workbenchLoading: false,
  });
  useGoalStore.setState({ goal: null, ref: null, loading: false, sessionId: null });
  useConfigStore.setState({ config: null });
  useCreativeStore.setState({
    providers: [],
    modelsByProvider: {},
    currentCanvas: null,
    savedCanvases: [],
    selectedNodeId: null,
    isExecuting: false,
    currentNodeId: null,
  });
  useGroupStore.setState({
    groups: [],
    loading: false,
    currentGroupId: null,
    messages: [],
    files: [],
    filesLoading: false,
    respondingAgents: {},
  });
  useModelCatalogStore.setState({ status: "idle", models: [], providers: [], providerRows: [], defaultModel: "" });
  useCanvasStore.setState({
    isOpen: false,
    artifacts: [],
    activeArtifactId: null,
    activeArtifact: null,
    scopes: {},
  });
}
