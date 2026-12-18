/**
 * 总管家悬浮窗（§5.9）：独立 Tauri WebviewWindow（label=butler），加载同一
 * bundle 经 `?window=butler` 分流渲染本壳。
 *
 * 形态（悬浮球优先）：启动即 56×56 悬浮球（常驻、置顶、可拖、不进任务栏），
 * 单击球展开为对话面板，面板「收成球」缩回。窗口尺寸/位置由本组件驱动
 * （conf 初始 56×56 + transparent，圆球视觉靠透明窗口 + CSS 圆形）。
 *
 * 交互约定（D12）：但ler 不阻塞提问；审批需用户处理时以 L4 强调卡出现在
 * 对话流（「转到会话」跳主窗口到对应 worker 会话用审批卡处理）。
 *
 * 对话流 = 独立对话日志（表达与执行分离）：只含用户发言与 send_message_to_user
 * 消息（GET/POST /v1/butler/conversation + butler_conversation 事件增量），按
 * kind 微信式渲染（文本 / 文件卡片 / 图片预览 / 视频播放器）+ 双侧头像（管家 =
 * 品牌 logo，用户 = 头像字符块，对齐设置页用户资料约定）；agent loop 循环
 * 消息留在 transcript，不进入对话视图。信箱只收系统通报（聚合摘要），不双写
 * 管家发言——原话一律在对话流呈现。
 */

import { useEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent } from "react";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { currentMonitor } from "@tauri-apps/api/window";

import { connectEvents } from "../../events";
import { useButlerStore } from "../../store/butlerStore";
import { useChatStore } from "../../store/chatStore";
import {
  mergeInbox,
  useTeamBridgeStore,
  type TeamBridgeKind,
  type TeamBridgeSummary,
} from "../../store/butlerTeamBridge";
import { useTheme } from "../../hooks/useTheme";
import type {
  ButlerConversationEntry,
  ButlerInboxItem,
} from "../../types/butler";
import { butlerApi } from "../../api/butler";
import {
  ButlerConversation,
  LEVEL_CLASS,
  entrySummary,
  focusWorkerSession,
  formatDay,
  formatTime,
  tsDate,
} from "./ButlerConversation";
import { openTeamDetail } from "./butlerActions";
import { ButlerDispatchSheet } from "./ButlerDispatchSheet";
import { ButlerSettingsModal } from "./ButlerSettingsModal";
import { ButlerAvatar } from "./ButlerAvatar";
import { useButlerAvatarStore } from "../../store/butlerAvatarStore";
import { ResizeHandles } from "../common/ResizeHandles";
import { Tooltip } from "../common/Tooltip";
import { ToastContainer } from "../common/Toast";
import { useToastStore } from "../../store/toastStore";

/** 悬浮球 / 对话面板尺寸（逻辑像素，与窗口 setSize 联动）。 */
const BALL_SIZE = 56;
const PANEL_DEFAULT_WIDTH = 380;
const PANEL_DEFAULT_HEIGHT = 560;
/** 面板缩放上下界（下界保证输入区可用；上界为硬顶，实际还受显示器可用区钳制）。 */
const PANEL_MIN_WIDTH = 320;
const PANEL_MIN_HEIGHT = 360;
const PANEL_MAX_WIDTH = 1200;
const PANEL_MAX_HEIGHT = 1600;
/** 面板尺寸记忆键（localStorage，跨重启恢复上次缩放结果）。 */
const PANEL_SIZE_KEY = "ava.butler.panelSize";

/** 读取记忆的面板尺寸（无记忆/数据损坏回退默认，并夹紧到上下界）。 */
function loadPanelSize(): { w: number; h: number } {
  let w = PANEL_DEFAULT_WIDTH;
  let h = PANEL_DEFAULT_HEIGHT;
  try {
    const raw = localStorage.getItem(PANEL_SIZE_KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as { w?: number; h?: number };
      if (typeof parsed.w === "number" && Number.isFinite(parsed.w)) w = parsed.w;
      if (typeof parsed.h === "number" && Number.isFinite(parsed.h)) h = parsed.h;
    }
  } catch (err) {
    console.debug("[butler] 面板尺寸记忆读取失败，回退默认:", err);
  }
  return {
    w: Math.min(Math.max(w, PANEL_MIN_WIDTH), PANEL_MAX_WIDTH),
    h: Math.min(Math.max(h, PANEL_MIN_HEIGHT), PANEL_MAX_HEIGHT),
  };
}

/** 持久化面板尺寸（夹紧到上下界；球形态固定 56×56，永不调用）。 */
function savePanelSize(w: number, h: number) {
  try {
    localStorage.setItem(
      PANEL_SIZE_KEY,
      JSON.stringify({
        w: Math.min(Math.max(Math.round(w), PANEL_MIN_WIDTH), PANEL_MAX_WIDTH),
        h: Math.min(Math.max(Math.round(h), PANEL_MIN_HEIGHT), PANEL_MAX_HEIGHT),
      }),
    );
  } catch (err) {
    console.debug("[butler] 面板尺寸记忆写入失败:", err);
  }
}

function inTauri(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** 团队动态类别徽标（与通知的 L2/L3/L4 并列，避免两路事件源视觉混淆）。 */
const TEAM_KIND_LABEL: Record<TeamBridgeKind, string> = {
  status: "团队",
  deliverables: "交付",
  system: "协作",
};

const TEAM_KIND_COLOR: Record<TeamBridgeKind, string> = {
  status: "var(--color-info)",
  deliverables: "var(--color-success)",
  system: "var(--color-text-secondary)",
};


function InboxRow({ item }: { item: ButlerInboxItem }) {
  const color = LEVEL_CLASS[item.level] ?? LEVEL_CLASS.L2;
  return (
    <Tooltip content={item.body} variant="multiline" wrapperClassName="block w-full">
      <div
        role="button"
        tabIndex={0}
        onClick={() => void focusWorkerSession(item.sessionId)}
        onKeyDown={(e) => {
          if (e.key === "Enter") void focusWorkerSession(item.sessionId);
        }}
        className="w-full cursor-pointer rounded-md px-2 py-1.5 text-left hover:bg-[var(--color-bg-hover)]"
      >
        <div className="flex items-center gap-1.5">
          <span
            className="rounded px-1 text-10 font-semibold"
            style={{ color, border: `1px solid ${color}` }}
          >
            {item.level}
          </span>
          <span className="min-w-0 flex-1 truncate text-12 text-[var(--color-text-primary)]">
            {item.title}
          </span>
          {item.sessionId ? (
            <span className="shrink-0 text-10 text-[var(--color-text-tertiary)]">转到会话 →</span>
          ) : null}
        </div>
      </div>
    </Tooltip>
  );
}

/**
 * 聊天记录 tab（微信式）：关键词检索（300ms 防抖走后端全量检索端点）+
 * 日期分组结果列表；点击行展开全文，关联会话的条目可跳转 worker 会话。
 */
function HistoryTab() {
  const [query, setQuery] = useState("");
  const [results, setResults] = useState<ButlerConversationEntry[] | null>(null);
  const [total, setTotal] = useState(0);
  const [searching, setSearching] = useState(false);
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const timerRef = useRef<number | null>(null);

  // 防抖检索：空输入清空结果；非空 300ms 后请求后端检索端点。
  useEffect(() => {
    const q = query.trim();
    if (!q) {
      setResults(null);
      setTotal(0);
      return;
    }
    if (timerRef.current != null) window.clearTimeout(timerRef.current);
    timerRef.current = window.setTimeout(() => {
      setSearching(true);
      void (async () => {
        try {
          const dto = await butlerApi.searchConversation(q);
          setResults(dto.entries);
          setTotal(dto.total);
        } catch (err) {
          console.error("[butler] 聊天记录检索失败:", err);
        } finally {
          setSearching(false);
        }
      })();
    }, 300);
    return () => {
      if (timerRef.current != null) window.clearTimeout(timerRef.current);
    };
  }, [query]);

  // 日期分组（时间正序结果按天切分，微信式居中日期分隔行）。
  const grouped = useMemo(() => {
    if (!results) return [];
    const out: { day: string | null; items: ButlerConversationEntry[] }[] = [];
    for (const e of results) {
      const d = tsDate(e.ts);
      const day = d ? formatDay(d) : null;
      const last = out[out.length - 1];
      if (last && last.day === day) last.items.push(e);
      else out.push({ day, items: [e] });
    }
    return out;
  }, [results]);

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      {/* 检索框（微信式常驻顶部） */}
      <div className="shrink-0 border-b border-[var(--color-border-default)] px-2.5 py-1.5">
        <input
          className="w-full rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-secondary)] px-2 py-1 text-12 outline-none focus:border-[var(--color-border-focus)]"
          placeholder="搜索聊天记录"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
        {results && query.trim() ? (
          <div className="mt-1 text-10 text-[var(--color-text-tertiary)]">
            {searching ? "搜索中…" : `共 ${total} 条记录${total > results.length ? "（显示最近部分）" : ""}`}
          </div>
        ) : null}
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto px-2.5 py-2">
        {!results ? (
          <div className="mt-8 text-center text-11 leading-relaxed text-[var(--color-text-tertiary)]">
            输入关键词检索与管家的全部聊天记录
          </div>
        ) : results.length === 0 ? (
          <div className="mt-8 text-center text-11 text-[var(--color-text-tertiary)]">
            {searching ? "搜索中…" : "未找到相关聊天记录"}
          </div>
        ) : (
          grouped.map(({ day, items }) => (
            <div key={day ?? "unknown"}>
              {day ? (
                <div className="py-1 text-center text-10 text-[var(--color-text-tertiary)]">
                  {day}
                </div>
              ) : null}
              {items.map((e) => {
                const d = tsDate(e.ts);
                const expanded = expandedId === e.id;
                return (
                  <div
                    key={e.id}
                    role="button"
                    tabIndex={0}
                    onClick={() => setExpandedId(expanded ? null : e.id)}
                    onKeyDown={(ev) => {
                      if (ev.key === "Enter") setExpandedId(expanded ? null : e.id);
                    }}
                    className="cursor-pointer rounded-md px-2 py-1.5 hover:bg-[var(--color-bg-hover)]"
                  >
                    <div className="flex items-center gap-1.5">
                      <span
                        className={`shrink-0 rounded px-1 text-10 font-semibold ${
                          e.role === "user"
                            ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                            : "bg-[var(--color-bg-tertiary)] text-[var(--color-text-secondary)]"
                        }`}
                      >
                        {e.role === "user" ? "我" : "管家"}
                      </span>
                      <span
                        className={`min-w-0 flex-1 text-12 text-[var(--color-text-primary)] ${
                          expanded ? "whitespace-pre-wrap break-words" : "truncate"
                        }`}
                      >
                        {expanded ? entrySummary(e) : entrySummary(e).slice(0, 60)}
                      </span>
                      {d ? (
                        <span className="shrink-0 text-10 text-[var(--color-text-tertiary)]">
                          {formatTime(d)}
                        </span>
                      ) : null}
                    </div>
                    {expanded && e.session_id ? (
                      <button
                        type="button"
                        className="mt-1 text-11 text-[var(--color-accent)]"
                        onClick={(ev) => {
                          ev.stopPropagation();
                          void focusWorkerSession(e.session_id ?? null);
                        }}
                      >
                        转到会话 →
                      </button>
                    ) : null}
                  </div>
                );
              })}
            </div>
          ))
        )}
      </div>
    </div>
  );
}

/**
 * 团队动态行（W3 事件桥投影）：状态迁移 / 交付物 / 协调面系统提示。
 * 点击跳主窗口团队详情——团队是团队，不是 worker 会话，动作必须区分。
 */
function TeamRow({ item }: { item: TeamBridgeSummary }) {
  return (
    <Tooltip content={item.body} variant="multiline" wrapperClassName="block w-full">
      <div
        role="button"
        tabIndex={0}
        onClick={() => void openTeamDetail(item.teamId)}
        onKeyDown={(e) => {
          if (e.key === "Enter") void openTeamDetail(item.teamId);
        }}
        className="w-full cursor-pointer rounded-md px-2 py-1.5 text-left hover:bg-[var(--color-bg-hover)]"
      >
        <div className="flex items-center gap-1.5">
          <span
            className="rounded px-1 text-10 font-semibold"
            style={{
              color: TEAM_KIND_COLOR[item.kind],
              border: `1px solid ${TEAM_KIND_COLOR[item.kind]}`,
            }}
          >
            {TEAM_KIND_LABEL[item.kind]}
          </span>
          <span className="min-w-0 flex-1 truncate text-12 text-[var(--color-text-primary)]">
            {item.title}
          </span>
          <span className="shrink-0 text-10 text-[var(--color-text-tertiary)]">打开团队 →</span>
        </div>
      </div>
    </Tooltip>
  );
}

/**
 * 通知信箱 tab：系统通报列表 + 团队动态（并列第二事件源）+ 本地关键词过滤 + 清空。
 *
 * 两路事件源在此**只在渲染层合并**（`mergeInbox`）：butler_notice 仍是信箱本体，
 * 团队动态不落 butlerStore，避免一条事实两处写。
 */
function InboxTab({ inbox }: { inbox: ButlerInboxItem[] }) {
  const summaries = useTeamBridgeStore((s) => s.summaries);
  const [query, setQuery] = useState("");
  // W2 派活面板：入口常驻（空态也要能派活给已有团队）。
  const [dispatchOpen, setDispatchOpen] = useState(false);
  const q = query.trim().toLowerCase();
  const feed = useMemo(() => {
    const merged = mergeInbox(inbox, summaries);
    if (!q) return merged;
    return merged.filter((e) =>
      (e.kind === "notice" ? [e.notice.title, e.notice.body] : [e.team.title, e.team.body])
        .join("\n")
        .toLowerCase()
        .includes(q),
    );
  }, [inbox, summaries, q]);
  const empty = inbox.length === 0 && summaries.length === 0;
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex shrink-0 items-center gap-2 border-b border-[var(--color-border-default)] px-2.5 py-1.5">
        <input
          className="min-w-0 flex-1 rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-secondary)] px-2 py-1 text-12 outline-none focus:border-[var(--color-border-focus)]"
          placeholder="搜索通知"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
        {empty ? null : (
          <button
            type="button"
            className="shrink-0 text-11 text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]"
            onClick={() => {
              useButlerStore.getState().clearInbox();
              useTeamBridgeStore.getState().clear();
            }}
          >
            清空
          </button>
        )}
        <button
          type="button"
          className="shrink-0 rounded-sm border border-[var(--color-border-default)] px-1.5 py-0.5 text-11 text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)]"
          onClick={() => setDispatchOpen(true)}
        >
          给团队派活
        </button>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto px-1.5 py-1">
        {empty ? (
          <div className="mt-8 text-center text-11 text-[var(--color-text-tertiary)]">
            暂无通知
          </div>
        ) : feed.length === 0 ? (
          <div className="mt-8 text-center text-11 text-[var(--color-text-tertiary)]">
            未找到匹配通知
          </div>
        ) : (
          feed.map((e) =>
            e.kind === "notice" ? (
              <InboxRow key={e.id} item={e.notice} />
            ) : (
              <TeamRow key={e.id} item={e.team} />
            ),
          )
        )}
      </div>
      <ButlerDispatchSheet isOpen={dispatchOpen} onClose={() => setDispatchOpen(false)} />
    </div>
  );
}

export function ButlerWindow() {
  // 主题跟随：悬浮窗不渲染 App（useTheme 只在主窗口挂载），本壳自行挂载——
  // 偏好读写 + system 配色监听 + 跨窗口 storage 同步均由 hook 内部处理，
  // 保证 data-theme 与主窗口一致（亮/暗/跟随系统三态，缺省亮色）。
  useTheme();
  const butlerSessionId = useButlerStore((s) => s.butlerSessionId);
  const inbox = useButlerStore((s) => s.inbox);
  const unread = useButlerStore((s) => s.unread);
  // 球角标 = 信箱未读 + 对话未读（面板不可见时收到的管家发言），单一数字。
  const conversationUnread = useButlerStore((s) => s.conversationUnread);
  const settings = useButlerStore((s) => s.settings);
  const running = useChatStore((s) => s.runningSessions);
  // 运行态投影（球角标呼吸点用；对话输入区的运行态由共享 ButlerConversation
  // 自理）：全局事件在 store 内统一维护 busyProjection，run_end 在此收尾。
  const butlerBusy = useButlerStore((s) => s.busyProjection);
  // 管家形象：设置页选定后悬浮球与标题条徽标替换为角色头像（null = 默认服务铃）。
  const hasAvatar = useButlerAvatarStore((s) => s.avatarId !== null);
  // 面板内 tab（微信式信息架构）：对话 / 聊天记录（检索）/ 通知信箱。
  const [tab, setTab] = useState<"chat" | "history" | "inbox">("chat");
  const [settingsOpen, setSettingsOpen] = useState(false);
  // toast 挂载点（UX 评审 P2-6）：悬浮窗是独立 Webview，转委派/跳转失败等
  // 提示需在窗口内可见，不能只依赖主窗口的 ToastContainer。
  const { toasts, removeToast } = useToastStore();
  // 形态：启动即悬浮球，单击展开对话面板（窗口尺寸随之切换）。
  const [mode, setMode] = useState<"ball" | "panel">("ball");
  const positionedRef = useRef(false);

  // 装配：发现 butler 会话 → 激活（运行状态订阅）→ 拉设置与对话日志。
  useEffect(() => {
    void (async () => {
      await useButlerStore.getState().discover();
      const id = useButlerStore.getState().butlerSessionId;
      if (id && useChatStore.getState().currentSessionId !== id) {
        await useChatStore.getState().activateSession(id);
      }
      await useButlerStore.getState().loadSettings();
      await useButlerStore.getState().loadConversation();
      await useButlerStore.getState().loadNotices();
    })();
  }, []);

  // 全局事件连接（S4：上移到 store，幂等 + 引用计数，与 ButlerConversation
  // 共用同一条 WS）：对话增量、信箱未读、会话重发现与在线状态统一处理。
  useEffect(() => useButlerStore.getState().initGlobalEvents(), []);

  // 团队动态桥（W3）：团队事件只走 per-team WS，全局流收不到——由桥按 running
  // 团队集合 diff 建/拆连接，把状态迁移与交付回流到信箱（渲染层合并）。
  useEffect(() => useTeamBridgeStore.getState().start(), []);

  // butler 会话运行收尾：订阅 per-session 事件流，仅消费 run_end（回合终态）
  // 兜底清忙——管家长回合内只派发不说话时，靠它解除「思考中」（悬浮窗不完整
  // 订阅 runningSessions 快照，本连接是运行态的可靠收尾通道）。
  useEffect(() => {
    if (!butlerSessionId) return;
    const conn = connectEvents(butlerSessionId, {
      onEvent: (event) => {
        if ((event as { type?: string }).type === "run_end") {
          useButlerStore.getState().setBusyProjection(false);
        }
      },
    });
    return () => conn.close();
  }, [butlerSessionId]);

  // 边车可能晚于悬浮窗就绪（窗口静态声明、应用启动即创建）：会话发现失败或
  // 返回空 id 时定时重试，直至发现成功——指数退避 3s 起、封顶 30s（UX 评审
  // P1-7），避免边车长时间未就绪时固定 3s 高频轮询空转；依赖变化自动清理。
  useEffect(() => {
    if (butlerSessionId) return;
    let delay = 3000;
    let timer = 0;
    const tick = () => {
      void useButlerStore
        .getState()
        .discover()
        .then(() => {
          if (useButlerStore.getState().butlerSessionId) return;
          delay = Math.min(delay * 2, 30000);
          timer = window.setTimeout(tick, delay);
        });
    };
    timer = window.setTimeout(tick, delay);
    return () => window.clearTimeout(timer);
  }, [butlerSessionId]);

  // butler 会话发现变化 → 激活（后端延迟就绪 / 会话重建场景）。
  useEffect(() => {
    if (butlerSessionId && useChatStore.getState().currentSessionId !== butlerSessionId) {
      void useChatStore.getState().activateSession(butlerSessionId);
    }
  }, [butlerSessionId]);

  // 悬浮球形态：透明窗口背景（圆球外区域透出桌面）+ 首次贴屏幕右下角。
  useEffect(() => {
    document.documentElement.style.background = "transparent";
    document.body.style.background = "transparent";
    if (!inTauri() || positionedRef.current) return;
    positionedRef.current = true;
    void (async () => {
      try {
        const win = getCurrentWebviewWindow();
        // conf 初始 resizable:true 是为面板缩放服务的；球形态运行时显式关闭，
        // 防止启动瞬间（React 未挂载前）窗口被拖拽变形。
        await win.setResizable(false);
        const { LogicalSize } = await import("@tauri-apps/api/dpi");
        // 防御性归位：启动必须就是 56×56 悬浮球（conf 已是 56，但若上一次
        // 面板态异常退出留了脏尺寸/被系统 DPI 重排，这里强制回球尺寸）。
        await win.setSize(new LogicalSize(BALL_SIZE, BALL_SIZE));
        const mon = await currentMonitor();
        if (!mon) return;
        const { LogicalPosition } = await import("@tauri-apps/api/dpi");
        // 用显示器**可用工作区**（已排除任务栏）定位：按整屏尺寸贴右下角会让
        // 球底部压到任务栏下面（高 DPI/大任务栏时尤其明显）。
        const area = mon.workArea.size.toLogical(mon.scaleFactor);
        const origin = mon.workArea.position.toLogical(mon.scaleFactor);
        await win.setPosition(
          new LogicalPosition(
            Math.max(origin.x, origin.x + area.width - 84),
            Math.max(origin.y, origin.y + area.height - 110),
          ),
        );
      } catch (err) {
        console.debug("[butler] 悬浮球初始定位失败:", err);
      }
    })();
  }, []);

  // 球体拖拽 + 点击展开（手动 pointer 方案）：按下记录起点，位移 > 6px 才
  // 调 startDragging() 进入系统拖拽；pointerup 时未进入拖拽视为单击展开。
  // 不用 data-tauri-drag-region——它在 mousedown 即捕获鼠标，与单击展开互斥。
  const dragRef = useRef<{ sx: number; sy: number; dragging: boolean } | null>(null);
  const onBallPointerDown = (e: React.PointerEvent) => {
    dragRef.current = { sx: e.clientX, sy: e.clientY, dragging: false };
  };
  const onBallPointerMove = (e: React.PointerEvent) => {
    const d = dragRef.current;
    if (!d || d.dragging) return;
    if (Math.hypot(e.clientX - d.sx, e.clientY - d.sy) > 6) {
      d.dragging = true;
      void getCurrentWebviewWindow().startDragging();
    }
  };
  const onBallPointerUp = () => {
    const d = dragRef.current;
    dragRef.current = null;
    if (d && !d.dragging) void expand();
  };

  // 展开：球位贴右下角时面板会向右下溢出屏幕，先钳制左上角再放大。
  // 时序约束（顺序不可颠倒）：先解除球形态遗留的 min/max（否则记忆尺寸被
  // 旧下界挡住）→ setResizable(true) → 按当前显示器钳制位置与尺寸 →
  // 最后落 min/max（面板形态的缩放边界）。
  const expand = async () => {
    setMode("panel");
    try {
      const win = getCurrentWebviewWindow();
      const { LogicalSize, LogicalPosition } = await import("@tauri-apps/api/dpi");
      await win.setMinSize(null);
      await win.setMaxSize(null);
      await win.setResizable(true);
      const { w, h } = loadPanelSize();
      const mon = await currentMonitor();
      if (mon) {
        const sf = await win.scaleFactor();
        const pos = (await win.outerPosition()).toLogical(sf);
        // 可用工作区（排除任务栏）：面板展开后底边同样不得压到任务栏下面。
        const area = mon.workArea.size.toLogical(mon.scaleFactor);
        const origin = mon.workArea.position.toLogical(mon.scaleFactor);
        // 可用区 16px 内边距兜底；max 不小于 min，避免极小屏 min>max 冲突。
        const maxW = Math.max(PANEL_MIN_WIDTH, area.width - 16);
        const maxH = Math.max(PANEL_MIN_HEIGHT, area.height - 16);
        const width = Math.min(w, maxW);
        const height = Math.min(h, maxH);
        const x = Math.max(origin.x, Math.min(pos.x, origin.x + area.width - width - 8));
        const y = Math.max(origin.y, Math.min(pos.y, origin.y + area.height - height - 8));
        await win.setPosition(new LogicalPosition(x, y));
        await win.setSize(new LogicalSize(width, height));
        await win.setMinSize(new LogicalSize(PANEL_MIN_WIDTH, PANEL_MIN_HEIGHT));
        await win.setMaxSize(new LogicalSize(maxW, maxH));
      } else {
        await win.setSize(new LogicalSize(w, h));
        await win.setMinSize(new LogicalSize(PANEL_MIN_WIDTH, PANEL_MIN_HEIGHT));
        await win.setMaxSize(new LogicalSize(PANEL_MAX_WIDTH, PANEL_MAX_HEIGHT));
      }
    } catch (err) {
      console.debug("[butler] 展开面板失败:", err);
    }
  };

  // 收成球：先切形态再缩窗（React 先渲染球，避免面板内容被压缩闪现）。
  // 时序约束：先解除面板 min/max（56 会被下界挡住）→ setSize → 最后关
  // resize，避免切换瞬间被用户拖拽变形。
  const collapseToBall = async () => {
    setMode("ball");
    try {
      const win = getCurrentWebviewWindow();
      const { LogicalSize } = await import("@tauri-apps/api/dpi");
      await win.setMinSize(null);
      await win.setMaxSize(null);
      await win.setSize(new LogicalSize(BALL_SIZE, BALL_SIZE));
      await win.setResizable(false);
    } catch (err) {
      console.debug("[butler] 收成悬浮球失败:", err);
    }
  };

  // 面板尺寸记忆：onResized 防抖落盘（球形态忽略——球尺寸固定 56）。
  // modeRef 避免随形态切换反复订阅/退订。
  const modeRef = useRef(mode);
  useEffect(() => {
    modeRef.current = mode;
  }, [mode]);
  useEffect(() => {
    if (!inTauri()) return;
    const win = getCurrentWebviewWindow();
    let timer: number | null = null;
    const unlisten = win.onResized(({ payload }) => {
      if (modeRef.current !== "panel") return;
      if (timer != null) window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        timer = null;
        void (async () => {
          try {
            const sf = await win.scaleFactor();
            const logical = payload.toLogical(sf);
            savePanelSize(logical.width, logical.height);
          } catch (err) {
            console.debug("[butler] 面板尺寸记忆失败:", err);
          }
        })();
      }, 300);
    });
    return () => {
      void unlisten.then((fn) => fn());
      if (timer != null) window.clearTimeout(timer);
    };
  }, []);

  // 双击状态条空白处复位默认面板尺寸（按钮上的双击不触发）。
  const resetPanelSize = () => {
    savePanelSize(PANEL_DEFAULT_WIDTH, PANEL_DEFAULT_HEIGHT);
    void (async () => {
      try {
        const { LogicalSize } = await import("@tauri-apps/api/dpi");
        await getCurrentWebviewWindow().setSize(
          new LogicalSize(PANEL_DEFAULT_WIDTH, PANEL_DEFAULT_HEIGHT),
        );
      } catch (err) {
        console.debug("[butler] 复位面板尺寸失败:", err);
      }
    })();
  };
  const onBarDoubleClick = (e: ReactMouseEvent) => {
    if ((e.target as HTMLElement).closest("button")) return;
    resetPanelSize();
  };

  const hideWindow = () => void getCurrentWebviewWindow().hide();

  const isRunning = useMemo(
    () => butlerBusy || (butlerSessionId ? running.includes(butlerSessionId) : false),
    [butlerBusy, running, butlerSessionId],
  );

  // 悬浮球形态：管家服务铃圆球或用户选定的管家角色头像（56×56，随主题切换），
  // 按住拖动挪位、单击展开；角标常驻。默认铃形符号 = 「总管家」语义，避免复用
  // Ava 人物头像造成的歧义；选定形象后由 ButlerAvatar 渲染头像铺满球面。
  if (mode === "ball") {
    return (
      <div className="h-screen w-screen overflow-hidden bg-transparent">
        <Tooltip content="管家（单击展开，按住拖动）" side="top" wrapperClassName="block size-full">
          <div
            role="button"
            aria-label="管家（单击展开，按住拖动）"
            onPointerDown={onBallPointerDown}
            onPointerMove={onBallPointerMove}
            onPointerUp={onBallPointerUp}
            className="relative size-full cursor-pointer select-none rounded-full shadow-xl ring-1 ring-black/10"
          >
            {/* 显式 size-full 铺满球面：不能用 absolute inset-0 约束 img——
                替换元素在 inset 约束下按固有尺寸（256px）渲染，启动时会
                被窗口裁成局部特写（收起重挂载才侥幸正常）。 */}
            <ButlerAvatar
              className="size-full"
              iconClassName="size-7 text-[var(--color-text-on-accent)]"
            />
            {!hasAvatar ? (
              /* 球面光泽：顶部高光 + 底部暗部，增强立体感（头像态不加光泽） */
              <span
                aria-hidden
                className="absolute inset-0 rounded-full"
                style={{
                  background:
                    "linear-gradient(to bottom, rgba(255,255,255,0.30), rgba(255,255,255,0.04) 42%, rgba(0,0,0,0.12))",
                }}
              />
            ) : null}
            {unread + conversationUnread > 0 ? (
              /* 角标必须完整落在 56×56 窗口内（越界即被窗口裁切）：贴角定位。
                  球是窗口内切圆，角落为透明区，角标仍呈外挂球缘的视觉效果。 */
              <span className="absolute right-0 top-0 flex h-4 min-w-4 items-center justify-center rounded-full bg-[var(--color-danger)] px-1 text-10 font-semibold text-white">
                {unread + conversationUnread > 9 ? "9+" : unread + conversationUnread}
              </span>
            ) : null}
            {isRunning ? (
              <span className="absolute bottom-0.5 left-1/2 size-1.5 -translate-x-1/2 animate-pulse rounded-full bg-[var(--color-success)]" />
            ) : null}
          </div>
        </Tooltip>
      </div>
    );
  }

  return (
    <div className="relative flex h-screen w-screen flex-col p-1.5">
      <ToastContainer toasts={toasts} removeToast={removeToast} />
      {/* 门面卡片：细边框 + 轻阴影（2px 收边）+ 圆角（窗口透明底透出卡外区域） */}
      <div
        className="flex size-full flex-col overflow-hidden rounded-xl border border-[var(--color-border-default)] bg-[var(--color-bg-app)] text-[var(--color-text-primary)]"
        style={{ boxShadow: "0 2px 2px rgba(0,0,0,0.10)" }}
      >
      {/* 状态条（拖拽区：加高至 h-11，整条可拖；双击空白复位默认尺寸） */}
      <div
        data-tauri-drag-region
        onDoubleClick={onBarDoubleClick}
        className="flex h-11 shrink-0 cursor-default items-center gap-2 border-b border-[var(--color-border-default)] px-3"
      >
        <ButlerAvatar className="size-6" iconClassName="size-3.5 text-[var(--color-text-on-accent)]" />
        <span data-tauri-drag-region className="text-13 font-semibold tracking-wide">
          管家
        </span>
        <span
          data-tauri-drag-region
          className={`flex items-center gap-1.5 rounded-full px-2 py-0.5 text-10 ${
            isRunning
              ? "bg-[var(--color-accent)] text-white"
              : "bg-[var(--color-bg-tertiary)] text-[var(--color-text-secondary)]"
          }`}
        >
          <span
            className={`size-1.5 rounded-full ${
              isRunning
                ? "animate-pulse bg-white/90"
                : "bg-[var(--color-text-tertiary)]"
            }`}
          />
          {isRunning ? "思考中" : "待命"}
        </span>
        <div className="ml-auto flex items-center gap-1">
          <Tooltip content="管家设置" side="top">
            <button
              type="button"
              className="rounded px-1.5 py-0.5 text-11 hover:bg-[var(--color-bg-hover)]"
              onClick={() => setSettingsOpen(true)}
            >
              设置
            </button>
          </Tooltip>
          <Tooltip content="缩回悬浮球" side="top">
            <button
              type="button"
              className="rounded px-1.5 py-0.5 text-11 hover:bg-[var(--color-bg-hover)]"
              onClick={() => void collapseToBall()}
            >
              收成球
            </button>
          </Tooltip>
          <button
            type="button"
            className="rounded px-1.5 py-0.5 text-11 hover:bg-[var(--color-bg-hover)]"
            onClick={hideWindow}
          >
            隐藏
          </button>
        </div>
      </div>

      {/* kill switch 生效横幅（但ler 自主行动已暂停） */}
      {settings?.kill_switch ? (
        <div className="shrink-0 bg-[var(--color-warning)] px-2.5 py-1 text-center text-11 text-white">
          管家已暂停：不派发信件、不心跳、不代批（worker 会话不受影响）
        </div>
      ) : null}

      {/* 设置模态窗（与主窗口管家视图共用同一组件） */}
      <ButlerSettingsModal isOpen={settingsOpen} onClose={() => setSettingsOpen(false)} />

      {/* 面板 tab 栏：对话 / 聊天记录 / 通知信箱（微信式信息架构） */}
      <div className="flex shrink-0 items-center gap-1 border-b border-[var(--color-border-default)] px-2">
        {(
          [
            ["chat", "对话"],
            ["history", "聊天记录"],
            ["inbox", "通知信箱"],
          ] as const
        ).map(([key, label]) => (
          <button
            key={key}
            type="button"
            className={`relative px-2 py-1.5 text-12 transition-colors ${
              tab === key
                ? "font-semibold text-[var(--color-accent)]"
                : "text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)]"
            }`}
            onClick={() => {
              // 进信箱即清未读（打开即已读，悬浮球角标同步消除）。
              if (key === "inbox") useButlerStore.getState().markAllRead();
              setTab(key);
            }}
          >
            {label}
            {key === "inbox" && unread > 0 ? (
              <span className="absolute -right-1 -top-0.5 rounded-full bg-[var(--color-danger)] px-1 text-10 font-semibold text-white">
                {unread > 9 ? "9+" : unread}
              </span>
            ) : null}
            {tab === key ? (
              <span className="absolute inset-x-1 bottom-0 h-0.5 rounded-full bg-[var(--color-accent)]" />
            ) : null}
          </button>
        ))}
      </div>

      {/* 对话 tab：共享对话界面（对话流 + 输入区，与主窗口管家视图同源） */}
      {tab === "chat" ? <ButlerConversation /> : null}

      {/* 聊天记录 tab：关键词检索历史对话 */}
      {tab === "history" ? <HistoryTab /> : null}

      {/* 通知信箱 tab：系统通报列表（本地过滤 + 清空） */}
      {tab === "inbox" ? <InboxTab inbox={inbox} /> : null}
      </div>
      {/* 8 向缩放热区（Tauri 环境才可用 startResizeDragging；置于卡片之上） */}
      {inTauri() ? <ResizeHandles /> : null}
    </div>
  );
}
