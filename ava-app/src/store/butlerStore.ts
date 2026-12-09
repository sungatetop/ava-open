/**
 * butler 悬浮窗状态（§5.9）：butler 会话发现 + 信箱流水 + 注意力设置（§5.5
 * 通知中心 / M2-④）+ 对话日志（表达与执行分离——对话窗唯一消息源）。
 *
 * 悬浮窗是独立 Tauri WebviewWindow（独立 JS 上下文），store 实例与主窗口
 * 互不共享；butler 会话 id 经专属发现端点检索（session_type === "butler"
 * 被主列表排除，设计 D1）。
 */

import { create } from "zustand";

import { butlerApi, type ButlerNoticeEntry, type ButlerRosterDto, type ButlerSettingsDto, type ButlerSettingsPatch } from "../api/butler";
import { sessionsApi } from "../api/sessions";
import { connectGlobalEvents, type EventConnection } from "../events";
import { useCanvasStore } from "./canvasStore";
import { notifyEscalationOnce, sendSystemNotice } from "../utils/butlerNotify";
import type { Attachment } from "../types/chat";
import type {
  ButlerInboxItem,
  ButlerPresentedFile,
  ButlerSettings,
  ButlerStreamEntry,
} from "../types/butler";

/** 信箱流水上限（超出丢弃最旧，悬浮窗内存预算内）。 */
const INBOX_MAX = 50;

/** 对话日志内存窗口上限（已加载条目总量的硬顶，超出丢最旧）。 */
const CONVERSATION_MAX = 1000;

/** 「加载更早消息」每页条数（与后端 CONVERSATION_PAGE 对齐）。 */
const CONVERSATION_PAGE = 200;

/** 初始加载条数：微信式轻首屏（大量历史经「加载更早消息」分页取）。 */
const CONVERSATION_INITIAL = 50;

/** 产物清单上限（按路径去重后的条数）。 */
const PRESENTED_MAX = 50;

/** 产物清单持久化键（同一 origin 下主窗口与悬浮窗共享；导出供登出/切号清理）。 */
export const BUTLER_PRESENTED_STORAGE_KEY = "ava.butler.presented";

/** Canvas 中「管家工作台」常驻标签的 id（进入管家视图创建，离开时收起）。 */
export const BUTLER_WORKBENCH_ID = "butler-workbench";

/** 读取已持久化的产物清单（损坏/缺失回退空列表）。 */
function loadPresented(): ButlerPresentedFile[] {
  try {
    const raw = localStorage.getItem(BUTLER_PRESENTED_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw) as ButlerPresentedFile[];
    return Array.isArray(parsed) ? parsed.filter((f) => typeof f?.path === "string") : [];
  } catch {
    return [];
  }
}

/** 持久化产物清单（失败仅调试日志：内存态仍可用）。 */
function savePresented(list: ButlerPresentedFile[]): void {
  try {
    localStorage.setItem(BUTLER_PRESENTED_STORAGE_KEY, JSON.stringify(list));
  } catch (err) {
    console.debug("[butler] 产物清单持久化失败:", err);
  }
}

/** 条目时间戳比较值（毫秒字符串优先，退化到 Date 解析；无法解析视为 0）。 */
const tsMs = (ts: string): number => {
  const ms = Number(ts);
  if (Number.isFinite(ms) && ms > 0) return ms;
  const parsed = new Date(ts).getTime();
  return Number.isNaN(parsed) ? 0 : parsed;
};

/** 全局事件连接（同一 Webview 内多组件共用一条 WS；引用计数归零才关闭）。 */
let globalEventsRefs = 0;
let globalEventsConn: EventConnection | null = null;

/** 设置端点 DTO → store 设置（丢弃 `morning_pool` 等运行态投影字段）。 */
function toSettings(dto: ButlerSettingsDto): ButlerSettings {
  return {
    kill_switch: dto.kill_switch,
    quiet_hours: dto.quiet_hours,
    budget: dto.budget,
    spend: dto.spend,
    auto_proposal: dto.auto_proposal,
  };
}

interface ButlerState {
  /** butler 常驻会话 id（未发现为 null，悬浮窗空态引导刷新）。 */
  butlerSessionId: string | null;
  /** 会话发现是否已完成（首屏防闪烁）。 */
  discovered: boolean;
  /** 最近一次 butler 装配失败原因（null = 正常/从未失败；UX 评审 P0-1：
   *  来自发现端点轮询与 butler_activation 事件双通道，供对话视图渲染
   *  差异化状态条——未配置模型 → 前往设置；装配故障 → 原因 + 重试）。 */
  activationError: string | null;
  /** 信箱流水（butler_notice 事件追加，新在前）。 */
  inbox: ButlerInboxItem[];
  /** 未读数（L2+ 进入计未读；打开信箱/跳转后清零）。 */
  unread: number;
  /** 对话未读数（面板不可见时收到的管家发言；展开对话即清零）。 */
  conversationUnread: number;
  /** 对话是否处于可见态（对话 tab + 窗口可见），由壳传入，供未读判定。 */
  panelVisible: boolean;
  /** 全局事件连接是否在线（断连时对话视图显示离线细条）。 */
  connected: boolean;
  /** 运行态投影（球角标呼吸点用）：用户发言置忙，run_end 清忙。 */
  busyProjection: boolean;
  setPanelVisible: (visible: boolean) => void;
  setBusyProjection: (busy: boolean) => void;
  /**
   * 建立全局事件连接（幂等 + 引用计数）：butler_conversation / butler_notice /
   * sessions_changed 三个分支集中在此处理，返回释放函数。
   */
  initGlobalEvents: () => () => void;
  /** 注意力设置（悬浮窗加载时拉取；设置面板保存回写）。 */
  settings: ButlerSettings | null;
  /** 对话日志（双方发言，时间正序；尾部窗口加载 + butler_conversation 增量）。 */
  conversation: ButlerStreamEntry[];
  /** 是否还有更早的对话条目（「加载更早消息」按钮显隐）。 */
  conversationHasMore: boolean;
  /** 日志损坏被跳过的行数（>0 历史区顶部展示一次性提示；UX 评审 P2-4）。 */
  conversationCorrupted: number;
  /** 是否正在加载更早消息（防重入）。 */
  conversationLoadingMore: boolean;
  /** 从会话列表发现 butler 常驻会话（后端未启动 butler 时不失败静默）。 */
  discover: () => Promise<void>;
  /** 手动重试 butler 装配（失败原因经事件/轮询通道回填 activationError）。 */
  retryActivation: () => Promise<void>;
  /** 追加信箱条目（同 id 去重；超过上限丢弃最旧）并计未读。 */
  pushInbox: (item: ButlerInboxItem) => void;
  /** 全部标记已读（打开通知中心时调用）。 */
  markAllRead: () => void;
  /** 拉取注意力设置（失败静默保持 null）。 */
  loadSettings: () => Promise<void>;
  /** 保存注意力设置（kill switch / 静默时段 / 预算 / 一次性授权）。 */
  saveSettings: (patch: ButlerSettingsPatch) => Promise<void>;
  /** 拉取对话日志尾部窗口（悬浮窗装配时一次；失败静默保持空）。 */
  loadConversation: () => Promise<void>;
  /**
   * 对账：重拉对话日志尾部窗口并按 id 幂等合并（run_end / 发送成功 / WS 重连后
   * 调用）——事件丢帧（含广播 Lagged）、边车重启导致的缺口由此自愈。
   */
  refreshConversation: () => Promise<void>;
  /** 加载更早的对话条目（prepend 到已加载窗口前；无更早或加载中为空操作）。 */
  loadMoreConversation: () => Promise<void>;
  /** 拉取信箱历史（落盘的系统通报，跨重启回看；按 id 与实时条目合并去重）。 */
  loadNotices: () => Promise<void>;
  /** 追加对话条目（同 id 去重；超过上限丢弃最旧）。实时事件条目附带转委派扩展字段。 */
  pushConversation: (entry: ButlerStreamEntry) => void;
  clearInbox: () => void;

  // ---- 管家工作台（Canvas 标签页：最近会话 + 产物） ----

  /** 台账投影（worker 指针/摘要 + L4 升级队列）；未加载为 null。 */
  roster: ButlerRosterDto | null;
  /** 运行中会话 id（`GET /v1/sessions/running` 真值）。 */
  runningIds: string[];
  /** 会话标题（补台账缺标题的场景，如漏账补登记）。 */
  sessionTitles: Record<string, string>;
  /** 工作台是否正在拉取（仅首屏骨架用，轮询不置位避免闪动）。 */
  workbenchLoading: boolean;
  /** 产物清单（Present 宣告的交付坐标，按路径去重、最新在前；localStorage 持久化）。 */
  presented: ButlerPresentedFile[];
  /** 合并一批 Present 宣告的产物（同一路径以最新一次为准）。 */
  pushPresented: (
    files: Array<{ path: string; display?: string; description?: string }>,
    sessionId?: string,
  ) => void;
  /** 拉取工作台数据：台账 + 运行态 + 会话标题（三者独立容错）。 */
  refreshWorkbench: () => Promise<void>;
  /** 在 Canvas 打开/激活 worker 会话标签（绑定 sessionId，复用 CanvasChatView）。 */
  openSessionInCanvas: (sessionId: string, title?: string) => void;
  /** 确保 Canvas 中存在并激活「管家工作台」标签。 */
  ensureWorkbenchTab: () => void;
  /** 输入框草稿（浮窗 / 嵌入 / 管家视图三态共享，切换不丢未发送内容）。 */
  draft: string;
  setDraft: (draft: string) => void;
  /** 待发送附件（同草稿：三态共享，发送后清空）。 */
  attachments: Attachment[];
  setAttachments: (attachments: Attachment[]) => void;
}

export const useButlerStore = create<ButlerState>((set) => ({
  butlerSessionId: null,
  discovered: false,
  activationError: null,
  inbox: [],
  unread: 0,
  conversationUnread: 0,
  panelVisible: false,
  // 乐观初值：连接建立前不闪「连接已中断」，仅在真正断开时置 false。
  connected: true,
  busyProjection: false,
  settings: null,
  conversation: [],
  conversationHasMore: false,
  conversationCorrupted: 0,
  conversationLoadingMore: false,
  roster: null,
  runningIds: [],
  sessionTitles: {},
  workbenchLoading: false,
  presented: loadPresented(),
  draft: "",
  attachments: [],

  discover: async () => {
    try {
      // butler 类型被会话主列表排除（设计 D1），经专属发现端点以 meta 权威检索。
      // activation_error 同步回填（UX 评审 P0-1）：轮询覆盖 WS 事件在连接建立
      // 前丢失的窗口，装配成功后端点返回 null 自然收敛。
      const { id, activation_error } = await sessionsApi.butlerSession();
      set({ butlerSessionId: id, discovered: true, activationError: activation_error ?? null });
    } catch (err) {
      console.error("[butler] 会话发现失败:", err);
      set({ discovered: true });
    }
  },

  retryActivation: async () => {
    try {
      const result = await butlerApi.activate();
      if (!result.ok && result.error) {
        // 端点不抛异常：失败原因直接回填（事件/轮询通道也会带同一原因）。
        set({ activationError: result.error });
      }
    } catch (err) {
      console.error("[butler] 手动激活失败:", err);
    }
  },

  pushInbox: (item) =>
    set((s) => {
      if (s.inbox.some((x) => x.id === item.id)) return s;
      return {
        inbox: [item, ...s.inbox].slice(0, INBOX_MAX),
        unread: s.unread + 1,
      };
    }),

  markAllRead: () => set({ unread: 0 }),

  // 可见期间收到的管家发言不计未读；转为可见即清零（展开面板 / 切到对话 tab）。
  setPanelVisible: (panelVisible) =>
    set((s) => ({
      panelVisible,
      conversationUnread: panelVisible ? 0 : s.conversationUnread,
    })),

  setBusyProjection: (busyProjection) => set({ busyProjection }),

  initGlobalEvents: () => {
    globalEventsRefs += 1;
    if (!globalEventsConn) {
      globalEventsConn = connectGlobalEvents({
        onEvent: (event) => {
          const type = (event as { type?: string }).type;
          if (type === "butler_conversation") {
            const payload = event as {
              entry?: ButlerStreamEntry;
              suggestion?: string | null;
              butler_session_id?: string | null;
            };
            if (!payload.entry?.id) return;
            const entry: ButlerStreamEntry = {
              ...payload.entry,
              suggestion: payload.suggestion ?? null,
              butlerSessionId: payload.butler_session_id ?? null,
            };
            // 用户发言（任意窗口发出）置忙；L4 升级必达提醒（跨窗口按条目 id 去重）。
            if (entry.role === "user") useButlerStore.getState().setBusyProjection(true);
            useButlerStore.getState().pushConversation(entry);
            if (entry.role === "butler" && entry.level === "L4") {
              notifyEscalationOnce(entry);
            }
            return;
          }
          if (type === "butler_notice") {
            const payload = event as {
              level?: string;
              title?: string;
              body?: string;
              session_id?: string | null;
              suggestion?: string | null;
              butler_session_id?: string | null;
              ts?: string;
            };
            const item: ButlerInboxItem = {
              id: `${payload.ts ?? "0"}:${payload.title ?? ""}`,
              level: payload.level ?? "L2",
              title: payload.title ?? "未命名通知",
              body: payload.body ?? "",
              sessionId: payload.session_id ?? null,
              suggestion: payload.suggestion ?? null,
              butlerSessionId: payload.butler_session_id ?? null,
              ts: payload.ts ?? "0",
            };
            useButlerStore.getState().pushInbox(item);
            if (item.level === "L3") {
              void sendSystemNotice(`管家：${item.title}`, item.body);
            }
            return;
          }
          if (type === "sessions_changed") {
            void useButlerStore.getState().discover();
            return;
          }
          if (type === "butler_activation") {
            // 激活状态事件（UX 评审 P0-1）：失败回填原因供状态条渲染并重试
            // 发现；就绪清空失败态并立即重发现，悬浮窗无需等下一轮轮询。
            const payload = event as { state?: string; reason?: string | null };
            if (payload.state === "ready") {
              set({ activationError: null });
              void useButlerStore.getState().discover();
              return;
            }
            if (payload.state === "failed") {
              set({ activationError: payload.reason ?? "butler 装配失败" });
              return;
            }
          }
        },
        onStatusChange: (connected) => set({ connected }),
      });
    }
    let released = false;
    return () => {
      if (released) return;
      released = true;
      globalEventsRefs = Math.max(0, globalEventsRefs - 1);
      if (globalEventsRefs === 0) {
        globalEventsConn?.close();
        globalEventsConn = null;
      }
    };
  },

  loadSettings: async () => {
    try {
      const dto = await butlerApi.settings();
      set({ settings: toSettings(dto) });
    } catch (err) {
      console.error("[butler] 设置读取失败:", err);
    }
  },

  saveSettings: async (patch) => {
    const dto = await butlerApi.updateSettings(patch);
    set({ settings: toSettings(dto) });
  },

  clearInbox: () => set({ inbox: [], unread: 0 }),

  loadConversation: async () => {
    try {
      const dto = await butlerApi.conversation(0, CONVERSATION_INITIAL);
      set({
        conversation: dto.entries,
        conversationHasMore: dto.has_more,
        conversationCorrupted: dto.corrupted ?? 0,
      });
    } catch (err) {
      console.error("[butler] 对话日志读取失败:", err);
    }
  },

  refreshConversation: async () => {
    try {
      // 有本地尾部走增量对账（since_ts，不受尾部窗口条数限制）；否则拉尾部窗口。
      const tailTs = useButlerStore.getState().conversation.slice(-1)[0]?.ts;
      const dto = tailTs
        ? await butlerApi.conversationSince(tailTs)
        : await butlerApi.conversation(0, CONVERSATION_INITIAL);
      set((st) => {
        const seen = new Set(st.conversation.map((e) => e.id));
        const missing = dto.entries.filter((e) => !seen.has(e.id));
        // 无缺口不触发更新（set 返回原 state → 不通知订阅者，避免多余渲染）。
        if (missing.length === 0) return st;
        return {
          // 按时间正序合并；不重置 conversationHasMore（保留已加载的更早历史游标）。
          conversation: [...st.conversation, ...missing]
            .sort((a, b) => tsMs(a.ts) - tsMs(b.ts))
            .slice(-CONVERSATION_MAX),
        };
      });
    } catch (err) {
      console.error("[butler] 对话对账失败:", err);
    }
  },

  loadMoreConversation: async () => {
    const s = useButlerStore.getState();
    if (s.conversationLoadingMore || !s.conversationHasMore) return;
    set({ conversationLoadingMore: true });
    try {
      // offset = 已加载条目数（尾部窗口游标：从末尾往前跳过已见条数）。
      const dto = await butlerApi.conversation(s.conversation.length, CONVERSATION_PAGE);
      set((st) => ({
        conversation: [...dto.entries, ...st.conversation].slice(-CONVERSATION_MAX),
        conversationHasMore: dto.has_more,
      }));
    } catch (err) {
      console.error("[butler] 更早消息加载失败:", err);
    } finally {
      set({ conversationLoadingMore: false });
    }
  },

  loadNotices: async () => {
    try {
      const dto = await butlerApi.notices();
      set((st) => {
        // 历史条目（时间正序）倒序续到实时流水尾部（inbox 新在前）；按后端
        // 稳定 id 去重；历史条目视为已读，不计未读。
        const seen = new Set(st.inbox.map((i) => i.id));
        const history = dto.entries
          .filter((e) => !seen.has(e.id))
          .reverse()
          .map<ButlerInboxItem>((e: ButlerNoticeEntry) => ({
            id: e.id,
            level: e.level,
            title: e.title,
            body: e.body,
            sessionId: e.session_id ?? null,
            suggestion: null,
            butlerSessionId: null,
            ts: e.ts,
          }));
        return { inbox: [...st.inbox, ...history].slice(-INBOX_MAX) };
      });
    } catch (err) {
      console.error("[butler] 信箱历史读取失败:", err);
    }
  },

  pushConversation: (entry) =>
    set((s) => {
      if (s.conversation.some((x) => x.id === entry.id)) return s;
      // 按 ts 二分插入：增量事件可能乱序到达，不能简单 append。
      const ts = tsMs(entry.ts);
      let lo = 0;
      let hi = s.conversation.length;
      while (lo < hi) {
        const mid = (lo + hi) >> 1;
        if (tsMs(s.conversation[mid].ts) <= ts) lo = mid + 1;
        else hi = mid;
      }
      const next = [...s.conversation];
      next.splice(lo, 0, entry);
      // 面板不可见时收到的管家发言累计对话未读；可见时由 setPanelVisible 清零。
      const bumpUnread = entry.role === "butler" && !s.panelVisible;
      return {
        conversation: next.slice(-CONVERSATION_MAX),
        conversationUnread: bumpUnread ? s.conversationUnread + 1 : s.conversationUnread,
      };
    }),

  // ---- 管家工作台 ----

  refreshWorkbench: async () => {
    // 三个数据源独立容错：任一失败只降级对应区块，不让工作台整体空白。
    const [roster, running, sessions] = await Promise.allSettled([
      butlerApi.roster(),
      sessionsApi.running(),
      sessionsApi.list(),
    ]);
    const sessionTitles: Record<string, string> = {};
    if (sessions.status === "fulfilled") {
      for (const s of sessions.value) sessionTitles[s.id] = s.title;
    }
    set({
      roster: roster.status === "fulfilled" ? roster.value : null,
      runningIds: running.status === "fulfilled" ? running.value.session_ids : [],
      sessionTitles,
      workbenchLoading: false,
    });
  },

  // 复用 Canvas 的 chat 标签：content 携带 `{sessionId}`，CanvasChatView 自行加载
  // 该会话历史并订阅事件流——不需要新写会话视图，也不抢主区 currentSessionId。
  openSessionInCanvas: (sessionId, title) => {
    if (!sessionId || sessionId === "butler") return;
    const canvas = useCanvasStore.getState();
    const id = `butler-session-${sessionId}`;
    if (canvas.artifacts.some((a) => a.id === id)) {
      canvas.switchArtifact(id);
      canvas.setIsOpen(true);
      return;
    }
    canvas.setArtifact({
      id,
      title: title || useButlerStore.getState().sessionTitles[sessionId] || "worker 会话",
      type: "chat",
      content: JSON.stringify({ sessionId }),
    });
  },

  ensureWorkbenchTab: () => {
    const canvas = useCanvasStore.getState();
    if (canvas.artifacts.some((a) => a.type === "butler_workbench")) {
      canvas.switchArtifact(BUTLER_WORKBENCH_ID);
      canvas.setIsOpen(true);
      return;
    }
    canvas.setArtifact({
      id: BUTLER_WORKBENCH_ID,
      title: "管家工作台",
      type: "butler_workbench",
      content: "",
    });
  },

  setDraft: (draft) => set({ draft }),

  setAttachments: (attachments) => set({ attachments }),

  pushPresented: (files, sessionId) =>
    set((s) => {
      if (files.length === 0) return s;
      const ts = Date.now().toString();
      // 新宣告优先：同一路径以最新一次为准（旧条目被覆盖），整体最新在前。
      const merged = new Map<string, ButlerPresentedFile>();
      for (const f of files) {
        if (!f.path) continue;
        merged.set(f.path, {
          path: f.path,
          display: f.display,
          description: f.description,
          sessionId,
          ts,
        });
      }
      for (const old of s.presented) {
        if (!merged.has(old.path)) merged.set(old.path, old);
      }
      const presented = [...merged.values()].slice(0, PRESENTED_MAX);
      savePresented(presented);
      return { presented };
    }),
}));
