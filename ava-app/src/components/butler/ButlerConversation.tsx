/**
 * 管家对话共享组件：悬浮窗面板「对话 tab」与主窗口管家视图复用的同一份
 * 对话界面（表达与执行分离的对话流渲染 + 输入区 + 发送 + 运行态）。
 *
 * 自治职责：butler 会话发现（失败定时重试）→ 对话日志尾部窗口加载 → 全局
 * 事件订阅（butler_conversation 增量按 id 去重、L4 升级 OS 通知带跨窗口去重）
 * → per-session run_end 收尾清忙 → 对话流自动滚底（首装瞬时、增量平滑）。
 * 消费方（悬浮窗 / 主窗口）是不同 Webview 上下文，各自持独立连接与 store，
 * 双方同挂时增量推送按 id 幂等。
 *
 * 拆分结构（纯移动，无逻辑改动）：
 * - butlerConversationShared.ts：时间格式化 / 条目摘要 / 附件 MIME / 文件打开
 * - butlerBubbles.tsx：文件 / 图片 / 视频气泡
 * - ButlerMessageItem.tsx：消息行与渲染兜底
 * - butlerActions.ts：转委派 / 跳转会话 / 打开模型设置
 * - useButlerRunEvents.ts：会话运行事件订阅（活动条 / 插话 / 交付物）
 * - ButlerChatStream.tsx：对话流（加载更早 / 状态条 / 终态卡 / 滚底）
 * - ButlerComposer.tsx：输入区（附件 / 插话 / 活动条 / 发送停止）
 */

import { useEffect, useMemo, useRef, useState } from "react";
import type { DragEvent as ReactDragEvent } from "react";

import { useChatScrollFollow } from "../../hooks/useChatScrollFollow";
import { useButlerStore } from "../../store/butlerStore";
import { useChatStore } from "../../store/chatStore";
import type { Attachment } from "../../types/chat";
import { butlerApi } from "../../api/butler";
import { apiErrorMessage } from "../../api/client";
import { filesApi } from "../../api/files";
import { sessionsApi } from "../../api/sessions";
import { getAssetUrl } from "../../utils/asset";
import { ButlerChatStream, type ButlerTimelineItem } from "./ButlerChatStream";
import { ButlerComposer } from "./ButlerComposer";
import { useButlerRunEvents, type ButlerActivity, type ButlerRunFailure } from "./useButlerRunEvents";
import {
  IMAGE_EXT_RE,
  fileNameOf,
  formatDay,
  formatElapsed,
  formatTime,
  mimeFromName,
  tsDate,
  type PickedFile,
} from "./butlerConversationShared";

// 对外导出保持不变（ButlerWindow 等消费方直接从这里 import）。
export {
  LEVEL_CLASS,
  fileNameOf,
  tsDate,
  formatDay,
  formatTime,
  formatElapsed,
  entrySummary,
} from "./butlerConversationShared";
export { delegateToButler, focusWorkerSession, openModelSettings, sendSystemNotice, notifyEscalationOnce } from "./butlerActions";

/**
 * 管家对话界面（共享）：上方对话流（加载更早消息 + 去头像消息行 + 智能滚底），
 * 下方一体化胶囊输入区。发现失败 / 未就绪 / 空对话各有引导态。
 *
 * `variant` 只影响内边距密度：`page` 用于管家视图/嵌入态，`overlay` 用于浮窗
 * （更紧凑）。草稿存在 `butlerStore.draft`，浮窗 ⇄ 嵌入切换不丢未发送内容。
 */
export function ButlerConversation({ variant = "page" }: { variant?: "page" | "overlay" }) {
  const butlerSessionId = useButlerStore((s) => s.butlerSessionId);
  const discovered = useButlerStore((s) => s.discovered);
  const conversation = useButlerStore((s) => s.conversation);
  const conversationHasMore = useButlerStore((s) => s.conversationHasMore);
  const conversationLoadingMore = useButlerStore((s) => s.conversationLoadingMore);
  // 最近一次装配失败原因（双通道：WS butler_activation 事件 + 发现端点轮询）
  // 与日志损坏行数——分别驱动未就绪差异化状态条（P0-1）与历史损坏提示（P2-4）。
  const activationError = useButlerStore((s) => s.activationError);
  const conversationCorrupted = useButlerStore((s) => s.conversationCorrupted);
  const running = useChatStore((s) => s.runningSessions);
  // 草稿提升到 store：浮窗 / 嵌入 / 管家视图三处共用同一份输入内容。
  const draft = useButlerStore((s) => s.draft);
  const setDraft = useButlerStore((s) => s.setDraft);
  // 待发送附件同样在 store：三态切换不丢；上传中禁发（避免只发出半批文件）。
  const attachments = useButlerStore((s) => s.attachments);
  const setAttachments = useButlerStore((s) => s.setAttachments);
  const [uploading, setUploading] = useState(false);
  // 附件上传失败提示（UX 评审 P1-6）：仅 UI 呈现，可在输入区上方关闭。
  const [uploadError, setUploadError] = useState<string | null>(null);
  const [dragOver, setDragOver] = useState(false);
  // 运行态乐观投影：发言后本地置忙、收到回复或 run_end 收尾——长回合期间
  // 输入区显示「思考中」并禁发（主窗口 runningSessions 快照可靠，悬浮窗面板
  // 靠本乐观态 + run_end 兜底）。
  const [butlerBusy, setButlerBusy] = useState(false);
  // 发送终态机（S1）：Submitting 门闩防连发；成功后才清草稿；失败保留内容并
  // 在对话流尾部追加本地错误行（不入日志）；离线转入单条待发缓冲，重连补发。
  const [submitting, setSubmitting] = useState(false);
  /** in-flight 同步门闩：state 更新是异步的，同一帧连按回车仍需 ref 挡住。 */
  const submittingRef = useRef(false);
  const [sendError, setSendError] = useState<string | null>(null);
  const [pendingSend, setPendingSend] = useState<{ text: string; attachments: Attachment[] } | null>(null);
  // 运行态活动条（S2）：只表达阶段与耗时，不暴露工具参数与结果。
  const [activity, setActivity] = useState<ButlerActivity | null>(null);
  // 回合失败卡（S2）：仅 UI 呈现，不入对话日志；outcome 决定文案与动作。
  const [runFailure, setRunFailure] = useState<ButlerRunFailure | null>(null);
  // 无回复兜底（UX 评审 P1-3）：回合正常结束但对话流没有新增管家发言时置位，
  // 本地提示行（不入日志），给「重试末轮」入口。
  const [runNoReply, setRunNoReply] = useState(false);
  const [stopping, setStopping] = useState(false);
  const stoppingRef = useRef(false);
  // 运行中插话（S3）：对话界面即时落盘，agent loop 侧进入队列并在下一步注入；
  // 排队态完全由服务端事件驱动（input_queued / input_queued_cancelled / input_injected）。
  const [queued, setQueued] = useState<Array<{ id: string; text: string }>>([]);
  /** 每秒自增一次，仅用于强制重渲染刷新活动条「用时」。 */
  const [, setClock] = useState(0);
  const pendingRef = useRef<{ text: string; attachments: Attachment[] } | null>(null);
  const submitRef = useRef<(text: string, atts: Attachment[], online?: boolean) => void>(() => {});
  // 用户滚上去阅读时不抢视口：新消息只点亮「有新消息」，点它才回到底部。
  const {
    scrollRef,
    contentRef,
    atBottom,
    jumpToBottom,
  } = useChatScrollFollow({
    messages: conversation,
    sessionId: butlerSessionId ?? null,
    pendingApprovals: 0,
  });

  // 装配：发现 butler 会话（幂等）→ 拉对话日志尾部窗口。不激活会话——主窗口
  // 的 ChatView 由 currentSessionId 驱动，激活 butler 会话会劫持主界面路由；
  // 会话级订阅等由消费方按需自理（悬浮窗壳负责 activate + 设置 + 信箱）。
  useEffect(() => {
    void (async () => {
      await useButlerStore.getState().discover();
      await useButlerStore.getState().loadConversation();
    })();
  }, []);

  // 全局事件连接（S4：上移到 store，幂等 + 引用计数）：对话增量、信箱未读、
  // 会话发现与在线状态统一由 store 处理；本组件只消费派生状态并做重连补发。
  const connected = useButlerStore((s) => s.connected);
  useEffect(() => useButlerStore.getState().initGlobalEvents(), []);

  // 面板可见态：可见期间收到的管家发言不计未读；展开面板/切到对话即清零。
  useEffect(() => {
    const sync = () =>
      useButlerStore.getState().setPanelVisible(document.visibilityState === "visible");
    sync();
    document.addEventListener("visibilitychange", sync);
    return () => {
      document.removeEventListener("visibilitychange", sync);
      useButlerStore.getState().setPanelVisible(false);
    };
  }, []);

  // 重连成功后对账：补齐断连期间的广播（含 Lagged 丢帧），并补发离线积压的
  // 唯一一条待发消息（S1：最多保留 1 条）。
  const prevConnectedRef = useRef(connected);
  useEffect(() => {
    const was = prevConnectedRef.current;
    prevConnectedRef.current = connected;
    if (!connected || was) return;
    void useButlerStore.getState().refreshConversation();
    const pending = pendingRef.current;
    if (pending) {
      pendingRef.current = null;
      setPendingSend(null);
      // 显式传 online=true：此时 store 的 connected 已翻转，但闭包里可能是旧值。
      submitRef.current(pending.text, pending.attachments, true);
    }
  }, [connected]);

  useButlerRunEvents({
    butlerSessionId,
    setButlerBusy,
    setActivity,
    setQueued,
    setStopping,
    stoppingRef,
    setRunFailure,
    setRunNoReply,
  });

  // 活动条计时：阶段不变时每秒重渲染一次刷新「用时」。
  useEffect(() => {
    if (!activity) return;
    const timer = setInterval(() => setClock((n) => n + 1), 1000);
    return () => clearInterval(timer);
  }, [activity?.startedAt]);

  // 边车可能晚于窗口就绪：会话发现失败或返回空 id 时定时重试，直至发现成功
  // ——指数退避 3s 起、封顶 30s（UX 评审 P1-7），避免边车长时间未就绪时固定
  // 3s 高频轮询空转；effect 依赖变化自动清理定时器。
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

  const isRunning = butlerBusy || (butlerSessionId ? running.includes(butlerSessionId) : false);

  // 微信式消息时间轴：跨天插日期分隔（2026-11-09）；同日相邻消息间隔超过
  // 5 分钟插时间分隔（HH:MM）——避免每条都带时间戳的噪音。同一发言人连续
  // 发言用 tight 收紧间距（时间去分隔符会打断分组）。
  const timeline = useMemo<ButlerTimelineItem[]>(() => {
    const out: ButlerTimelineItem[] = [];
    let prevDay: string | null = null;
    let prevMs = 0;
    let prevRole: string | null = null;
    for (const entry of conversation) {
      const d = tsDate(entry.ts);
      let tight = prevRole === entry.role;
      if (d) {
        const day = formatDay(d);
        if (day !== prevDay) {
          out.push({ key: `day-${entry.id}`, type: "divider", label: day });
          prevDay = day;
          prevMs = d.getTime();
          tight = false;
        } else if (d.getTime() - prevMs > 5 * 60 * 1000) {
          out.push({ key: `time-${entry.id}`, type: "divider", label: formatTime(d) });
          prevMs = d.getTime();
          tight = false;
        }
      }
      out.push({ key: entry.id, type: "msg", entry, tight });
      prevRole = entry.role;
    }
    return out;
  }, [conversation]);

  const canSend =
    Boolean(draft.trim() || attachments.length > 0) &&
    Boolean(butlerSessionId) &&
    !uploading &&
    !submitting;

  // 附件统一经 /v1/uploads 落盘，随发言提交给管家（图片内联进上下文、文档
  // 以 file:// 引用进入，管家用读类工具分析后决定派发）。统一落点是数据目录
  // 的 `uploads/`（保留原始文件名，同名加序号）：不受缓存清理影响，持久可回溯。
  const uploadFiles = async (files: PickedFile[]) => {
    if (files.length === 0) return;
    setUploading(true);
    setUploadError(null);
    try {
      const added: Attachment[] = [];
      for (const f of files) {
        const resp = "srcPath" in f
          ? await filesApi.uploadFromPath(f.srcPath, f.name, f.mime)
          : await filesApi.upload(f.blob, f.name, f.mime);
        added.push({
          id: `butler-att-${Date.now()}-${added.length}`,
          name: resp.name,
          path: resp.path,
          type: resp.mime_type,
          mimeType: resp.mime_type,
          url: "blob" in f ? URL.createObjectURL(f.blob) : "",
          size: resp.size,
        });
      }
      setAttachments([...useButlerStore.getState().attachments, ...added]);
    } catch (err) {
      console.error("[butler] 附件上传失败:", err);
      // 用户必须可感知（UX 评审 P1-6）：输入区上方提示，发送流程不受影响。
      setUploadError(apiErrorMessage(err));
    } finally {
      setUploading(false);
    }
  };

  // 选择附件：Tauri 走系统选择器（图片读回内容多模态内联，文档只传本地路径
  // 由服务端复制），浏览器验证模式回退 <input type="file">。
  const pickAttachments = async () => {
    try {
      const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
      if (!isTauri) {
        const picked = await new Promise<File[]>((resolve) => {
          const input = document.createElement("input");
          input.type = "file";
          input.multiple = true;
          input.onchange = () => resolve(Array.from(input.files ?? []));
          input.click();
        });
        await uploadFiles(
          picked.map((f) => ({ name: f.name, mime: f.type || mimeFromName(f.name), blob: f })),
        );
        return;
      }
      const { open } = await import("@tauri-apps/plugin-dialog");
      const selected = await open({ multiple: true, title: "选择文件" });
      if (!selected) return;
      const paths = Array.isArray(selected) ? selected : [selected];
      const files: PickedFile[] = [];
      for (const p of paths) {
        const name = fileNameOf(p);
        if (IMAGE_EXT_RE.test(name)) {
          const res = await fetch(getAssetUrl(p));
          if (!res.ok) throw new Error(`读取文件失败: ${p}`);
          const blob = await res.blob();
          files.push({ name, mime: blob.type || mimeFromName(name), blob });
        } else {
          files.push({ name, mime: mimeFromName(name), srcPath: p });
        }
      }
      await uploadFiles(files);
    } catch (err) {
      console.error("[butler] 选择附件失败:", err);
      // 读文件/选文件失败同样上浮（UX 评审 P1-6），不让用户误以为已添加。
      setUploadError(apiErrorMessage(err));
    }
  };

  // 拖入文件上传：仅对携带文件的拖拽生效（不干扰内部节点拖拽）。
  const onDragOver = (e: ReactDragEvent) => {
    if (!e.dataTransfer.types.includes("Files")) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = "copy";
    setDragOver(true);
  };
  const onDragLeave = (e: ReactDragEvent) => {
    // dragleave 在移入/移出子元素时也会触发，仅在真正离开输入区时复位高亮。
    if (e.currentTarget.contains(e.relatedTarget as Node | null)) return;
    setDragOver(false);
  };
  const onDrop = (e: ReactDragEvent) => {
    e.preventDefault();
    setDragOver(false);
    const files = Array.from(e.dataTransfer.files);
    if (files.length === 0) return;
    void uploadFiles(
      files.map((f) => ({ name: f.name, mime: f.type || mimeFromName(f.name), blob: f })),
    );
  };

  // 离线缓冲：只保留 1 条（恢复后一次性灌入大量过期指令弊大于利）；再发时
  // 保留当前草稿并提示，不覆盖已排队的内容。
  const queuePending = (text: string, atts: Attachment[]) => {
    if (pendingRef.current) {
      setSendError("已有 1 条消息在等待连接恢复后发送，请稍候再发。");
      return;
    }
    const payload = { text, attachments: atts };
    pendingRef.current = payload;
    setPendingSend(payload);
    setDraft("");
    if (atts.length > 0) {
      const sent = new Set(atts.map((a) => a.id));
      setAttachments(useButlerStore.getState().attachments.filter((a) => !sent.has(a.id)));
    }
  };

  // 发送核心（S1 状态机）：Submitting 门闩 → 离线进缓冲 → POST → 成功才清草稿，
  // 失败保留输入内容并在对话流尾部给出可重试的本地错误行。
  // `online` 供重连补发显式覆盖（WS 回调闭包里的 connected 是旧值）。
  const submit = async (text: string, atts: Attachment[], online: boolean = connected) => {
    if (!butlerSessionId) return;
    if (!text.trim() && atts.length === 0) return;
    if (submittingRef.current) return;
    if (!online) {
      queuePending(text, atts);
      return;
    }
    submittingRef.current = true;
    setSubmitting(true);
    setSendError(null);
    try {
      const { entries } = await butlerApi.sendToConversation(
        text,
        atts.map((a) => ({ name: a.name, path: a.path ?? "", type: a.mimeType || a.type })),
      );
      // 成功后才清空：期间用户若已改动草稿则保留新内容，只移除已发送的附件。
      if (useButlerStore.getState().draft === text) setDraft("");
      if (atts.length > 0) {
        const sent = new Set(atts.map((a) => a.id));
        setAttachments(useButlerStore.getState().attachments.filter((a) => !sent.has(a.id)));
      }
      for (const entry of entries ?? []) useButlerStore.getState().pushConversation(entry);
      setButlerBusy(true);
      setRunNoReply(false);
      // 发送成功后对账一次：覆盖「回复先于发送响应到达但事件丢失」的缺口。
      void useButlerStore.getState().refreshConversation();
    } catch (err) {
      console.error("[butler] 发言发送失败:", err);
      setSendError(apiErrorMessage(err));
      // 内容不丢：正常失败时草稿仍在输入区；离线缓冲补发失败时草稿已清空，
      // 这里把文本与附件退回输入区（同 id 附件去重后前置）。
      if (!useButlerStore.getState().draft) setDraft(text);
      if (atts.length > 0) {
        const current = useButlerStore.getState().attachments;
        const ids = new Set(current.map((a) => a.id));
        const restore = atts.filter((a) => !ids.has(a.id));
        if (restore.length > 0) setAttachments([...restore, ...current]);
      }
    } finally {
      submittingRef.current = false;
      setSubmitting(false);
    }
  };
  submitRef.current = (text, atts, online) => void submit(text, atts, online);

  const send = () => {
    if (submitting) return;
    void submit(draft, attachments);
  };

  // 重试直接用输入区当前内容（失败后草稿与附件都保留着），不重放旧快照。
  const retrySend = () => {
    if (pendingRef.current) return;
    setSendError(null);
    send();
  };

  // 停止本轮（S2）：后端中断能力已存在；终态以 run_end(interrupted) 收尾，
  // 不做乐观移除，避免中断请求失败时状态错乱。
  const stopRun = async () => {
    if (!butlerSessionId || stoppingRef.current) return;
    stoppingRef.current = true;
    setStopping(true);
    try {
      await sessionsApi.interrupt(butlerSessionId);
    } catch (err) {
      stoppingRef.current = false;
      setStopping(false);
      setSendError(apiErrorMessage(err));
    }
  };

  // 失败卡动作：重试走会话级「重试末轮」（不新增用户提问）；复制只复制错误详情。
  const retryRun = async () => {
    // 失败卡与「无回复兜底卡」共用重试末轮入口。
    if (!butlerSessionId || (!runFailure && !runNoReply)) return;
    setRunFailure(null);
    setRunNoReply(false);
    setActivity({ label: "正在重试…", startedAt: Date.now(), steps: 0 });
    try {
      await sessionsApi.retry(butlerSessionId);
    } catch (err) {
      setActivity(null);
      setSendError(apiErrorMessage(err));
    }
  };

  const copyFailureDetail = () => {
    if (!runFailure?.detail) return;
    void navigator.clipboard?.writeText(runFailure.detail).catch(() => {});
  };

  // 撤回待注入插话（S3）：服务端 409（已注入 / 不在队列）也按「已消费」处理，
  // 本地以服务端状态为准移除 chip，不做乐观回滚。
  const cancelQueued = async (itemId: string) => {
    if (!butlerSessionId) return;
    try {
      await sessionsApi.cancelSteering(butlerSessionId, itemId);
    } catch (err) {
      console.debug("[butler] 撤回插话未生效:", err);
    } finally {
      setQueued((q) => q.filter((x) => x.id !== itemId));
    }
  };

  // 「加载更早消息」：prepend 后按新增高度差锚定滚动位置（微信式，
  // 视口停在被加载的旧消息上，不跳底）。
  const loadMoreWithAnchor = async () => {
    const el = scrollRef.current;
    const prevHeight = el?.scrollHeight ?? 0;
    await useButlerStore.getState().loadMoreConversation();
    requestAnimationFrame(() => {
      if (el) el.scrollTop = el.scrollHeight - prevHeight;
    });
  };

  const activityElapsed = activity ? formatElapsed(Date.now() - activity.startedAt) : "";
  const failureIsStop = runFailure?.outcome === "interrupted";
  const failureTitle = !runFailure
    ? ""
    : failureIsStop
      ? "已停止"
      : runFailure.outcome === "max_turns_exceeded"
        ? "本轮步数上限"
        : "本轮失败";
  const failureBody = !runFailure
    ? ""
    : failureIsStop
      ? "本轮已停止，可继续输入新指令。"
      : runFailure.outcome === "max_turns_exceeded"
        ? "已达到本轮最大步数，建议拆分任务后重发。"
        : runFailure.detail || "模型调用失败，请稍后重试。";

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      {/* 聊天区：浅灰底 + 居中日期/时间分隔；管家为无气泡正文，用户为右侧胶囊 */}
      <ButlerChatStream
        variant={variant}
        scrollRef={scrollRef}
        contentRef={contentRef}
        atBottom={atBottom}
        jumpToBottom={jumpToBottom}
        conversationHasMore={conversationHasMore}
        conversationLoadingMore={conversationLoadingMore}
        onLoadMore={() => void loadMoreWithAnchor()}
        conversationCorrupted={conversationCorrupted}
        discovered={discovered}
        butlerSessionId={butlerSessionId}
        activationError={activationError}
        conversationLength={conversation.length}
        timeline={timeline}
        runFailure={runFailure}
        failureIsStop={failureIsStop}
        failureTitle={failureTitle}
        failureBody={failureBody}
        onRetryRun={() => void retryRun()}
        onCopyFailureDetail={copyFailureDetail}
        onDismissRunFailure={() => setRunFailure(null)}
        runNoReply={runNoReply}
        onDismissRunNoReply={() => setRunNoReply(false)}
        sendError={sendError}
        pendingSend={Boolean(pendingSend)}
        onRetrySend={retrySend}
        submitting={submitting}
        onDismissSendError={() => setSendError(null)}
      />

      {/* 输入区：微信式（附件 chip 行 + 浅色输入框 + 右侧「发送」按钮）；整块可拖入文件上传 */}
      <ButlerComposer
        variant={variant}
        dragOver={dragOver}
        onDragOver={onDragOver}
        onDragLeave={onDragLeave}
        onDrop={onDrop}
        queued={queued}
        onCancelQueued={(id) => void cancelQueued(id)}
        activity={activity}
        activityElapsed={activityElapsed}
        connected={connected}
        pendingSend={Boolean(pendingSend)}
        uploadError={uploadError}
        onDismissUploadError={() => setUploadError(null)}
        attachments={attachments}
        onRemoveAttachment={(id) => setAttachments(attachments.filter((x) => x.id !== id))}
        butlerSessionId={butlerSessionId}
        uploading={uploading}
        onPickAttachments={() => void pickAttachments()}
        draft={draft}
        onDraftChange={setDraft}
        onSend={send}
        isRunning={isRunning}
        stopping={stopping}
        onStopRun={() => void stopRun()}
        submitting={submitting}
        canSend={canSend}
      />
    </div>
  );
}
