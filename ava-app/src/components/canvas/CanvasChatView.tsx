// 画布内嵌聊天（Canvas Chat）：对齐 Qbot 的 CanvasChatView。
// 每个 chat 标签通过 artifact.content 绑定一个独立会话（{ sessionId }），
// 标签间互不干扰：本组件维护自身独立的 messages / WS 连接 / 审批 / 提问，
// 不依赖全局 chatStore 的会话状态，因此「新建会话」只影响当前标签。
import { useEffect, useMemo, useRef, useState } from "react";
import { MessageSquare, Plus, Loader2 } from "lucide-react";
import { MessageList } from "../chat/MessageList";
import { QueueDock } from "../chat/QueueDock";
import { Tooltip } from "../common/Tooltip";
import { MessageInput } from "../chat/MessageInput";
import { QuestionPopover } from "../common/QuestionPopover";
import { useCanvasStore } from "../../store/canvasStore";
import { useChatStore } from "../../store/chatStore";
import { useToastStore } from "../../store/toastStore";
import { sessionsApi } from "../../api/sessions";
import type { MessageDto } from "../../api/sessions";
import { approvalApi } from "../../api/approvals";
import { questionApi } from "../../api/questions";
import { connectEvents, EventConnection } from "../../events";
import { useDraftPersistence } from "../../hooks/useDraftPersistence";
import { handleBrowserCmdRequest } from "../../utils/browserCommandHandler";
import { messageQuestion } from "../../utils/questionResult";
import { todoListOf, todoSummary } from "../../utils/todoDisplay";
import { EngineEvent, ApprovalReply } from "../../types/engine";
import { Message } from "../../types/chat";
import {
  reduceChatEvent,
  chatEventEffects,
  hydratePendingRequests,
  nextId,
  compactRunningCard,
  ChatRuntimeState,
  resolveApprovalCards,
} from "../../store/chatEventApplier";
import { isHiddenNoticeKind } from "../../store/messageProjection";
import { normalizePath } from "../../utils/workspace";
import { resolveChatModelGuard } from "../../store/modelCatalogStore";
import { useAppViewStore } from "../../store/appViewStore";

interface CanvasChatViewProps {
  workspacePath?: string;
}

interface ChatArtifactState {
  sessionId?: string;
}

function parseArtifactState(content: string): ChatArtifactState {
  if (!content.trim()) return {};
  try {
    const parsed = JSON.parse(content) as ChatArtifactState;
    return typeof parsed === "object" && parsed !== null ? parsed : {};
  } catch {
    return {};
  }
}

const EMPTY_RUNTIME: ChatRuntimeState = {
  messages: [],
  isLoading: false,
  runningSessions: [],
  pendingApprovals: [],
  activeQuestion: null,
  fileRevision: 0,
  todos: [],
  contextUsage: null,
  sessionUsage: null,
  projectionSeq: 0,
  compacting: false,
  compactionSource: null,
  turnDeliverables: {},
  changesByTurn: {},
};

export function CanvasChatView({ workspacePath }: CanvasChatViewProps) {
  const activeArtifact = useCanvasStore((s) => s.activeArtifact);
  const setArtifact = useCanvasStore((s) => s.setArtifact);
  const workspaces = useChatStore((s) => s.workspaces);
  const currentWorkspaceId = useChatStore((s) => s.currentWorkspaceId);
  const setCurrentWorkspace = useChatStore((s) => s.setCurrentWorkspace);
  const bumpFileRevision = useChatStore((s) => s.bumpFileRevision);
  // 当前选中模型全局单值（P10 前端半步）：与主聊天视图互通，刷新/重启保留。
  const selectedModel = useChatStore((s) => s.selectedModel);
  const setSelectedModel = useChatStore((s) => s.setSelectedModel);

  const [input, setInput] = useState("");
  const [isBinding, setIsBinding] = useState(false);
  const [boundSessionId, setBoundSessionId] = useState<string | null>(null);
  const [runtime, setRuntime] = useState<ChatRuntimeState>(EMPTY_RUNTIME);
  const connectionRef = useRef<EventConnection | null>(null);
  const boundSessionIdRef = useRef<string | null>(null);
  /** 本组件自行新建并写回 artifact 的会话（标签 id + 会话 id）：标签激活 effect 据此跳过一次性重置/重拉。 */
  const selfBoundRef = useRef<{ artifactId: string; sessionId: string } | null>(null);
  // 输入草稿按画布标签绑定的会话持久化（对齐 dsh）：切标签读回 / 实时写回 / 刷新不丢。
  useDraftPersistence(boundSessionId, input, setInput);

  const artifactId = activeArtifact?.id ?? null;
  const selectedWorkspace = workspaces.find((w) => w.id === currentWorkspaceId) ?? null;

  // 工作区绝对路径（对齐 Qbot workspacePath prop）。
  const resolvedWorkspacePath = workspacePath ?? selectedWorkspace?.path ?? undefined;

  // 订阅当前绑定会话的事件流：每个 chat 标签独立一条 WS 连接，互不干扰。
  useEffect(() => {
    if (!boundSessionId) return;
    const applyEvent = (event: EngineEvent) => {
      // 副作用（刷新文件树/会话列表）在 setState 之外执行，避免渲染期间更新其他组件。
      const effects = chatEventEffects(event);
      if (effects.fileChanged) bumpFileRevision();
      if (effects.refreshSessions) void useChatStore.getState().refreshSessions();
      setRuntime((prev) =>
        reduceChatEvent(prev, event, {
          sessionId: boundSessionId,
        }),
      );
    };
    connectionRef.current?.close();
    // WS 重连恢复（§9-2）：压缩过程指示由 live-only notice 驱动，断线窗口错过即丢；
    // 重连成功后按 server 权威运行快照补插运行卡片（与 chatStore 恢复语义一致）。
    const recoverCompaction = async (sid: string) => {
      const running = await sessionsApi.running().catch(() => null);
      if (!running || running.session_phases?.[sid] !== "compacting") return;
      setRuntime((prev) =>
        prev.messages.some((m) => m.role === "notice" && m.notice?.kind === "compact_running")
          ? prev.compacting
            ? prev
            : { ...prev, compacting: true }
          : { ...prev, compacting: true, messages: [...prev.messages, compactRunningCard(sid, "manual")] },
      );
    };
    connectionRef.current = connectEvents(boundSessionId, {
      onEvent: applyEvent,
      onStatusChange: (connected) => {
        console.info(`[canvas-chat] session ${boundSessionId} ${connected ? "connected" : "disconnected"}`);
        if (connected) void recoverCompaction(boundSessionId);
      },
      onBrowserCmdRequest: (dispatch) => handleBrowserCmdRequest(dispatch),
    });
    return () => {
      connectionRef.current?.close();
      connectionRef.current = null;
    };
  }, [boundSessionId, bumpFileRevision]);

  // 标签激活时：已有绑定会话则切换过去；否则新建并绑定。
  useEffect(() => {
    if (!activeArtifact || activeArtifact.type !== "chat") return;
    const state = parseArtifactState(activeArtifact.content);

    // 本组件刚自行绑定（新建会话 / 跨工作空间新建）写回的 sessionId：跳过重置与重拉，
    // 否则会把 handleSend 刚插入的乐观消息与输入态冲掉。仅跳过这一次，切走再切回仍正常重载。
    const selfBound = selfBoundRef.current;
    if (selfBound && selfBound.artifactId === artifactId && selfBound.sessionId === state.sessionId) {
      selfBoundRef.current = null;
      return;
    }

    // 重置运行时状态，避免切换标签时残留上一标签的消息。
    setRuntime(EMPTY_RUNTIME);
    setInput("");
    setSelectedModel("");

    if (state.sessionId) {
      boundSessionIdRef.current = state.sessionId;
      setBoundSessionId(state.sessionId);
      void loadSessionMessages(state.sessionId);
      return;
    }

    if (boundSessionIdRef.current === artifactId) return;
    boundSessionIdRef.current = artifactId;
    setIsBinding(true);
    void createAndBind()
      .catch((err) => console.error("[CanvasChatView] 创建会话失败:", err))
      .finally(() => setIsBinding(false));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [artifactId, activeArtifact?.content]);

  // 加载已绑定会话的历史消息。
  const loadSessionMessages = async (sessionId: string) => {
    try {
      // 消息、运行态、未决审批并行拉取：刷新后恢复 isLoading 与 ApprovalCard / QuestionPopover。
      const [dtos, running, approvals] = await Promise.all([
        sessionsApi.messages(sessionId),
        sessionsApi.running().catch(() => ({ session_ids: [] as string[] })),
        sessionsApi.getApprovals(sessionId).catch(() => ({ events: [] })),
      ]);
      const hydrated = hydratePendingRequests(approvals.events, sessionId);
      const messages = dtos
        .filter((d) => !(d.role === "notice" && isHiddenNoticeKind(d.notice?.kind)))
        .map(toMessage);
      if (hydrated.questionMessage) messages.push(hydrated.questionMessage);
      setRuntime((prev) => ({
        ...prev,
        messages,
        runningSessions: running.session_ids,
        isLoading: running.session_ids.includes(sessionId),
        pendingApprovals: hydrated.pendingApprovals,
        activeQuestion: hydrated.activeQuestion,
      }));
    } catch (err) {
      // 新建会话尚无消息时后端返回 404（无 jsonl 文件），视为空会话而非错误。
      if (err instanceof Error && err.message.includes("[404]")) {
        setRuntime((prev) => ({ ...prev, messages: [] }));
        return;
      }
      console.error("[CanvasChatView] 加载消息失败:", err);
      setRuntime((prev) => ({ ...prev, messages: [] }));
    }
  };

  // 创建新会话并绑定到当前 chat 标签。
  // `targetWorkspacePath` 显式指定会话归属工作空间（欢迎卡片跨工作空间点击时传入）；
  // 缺省沿用当前标签解析出的工作空间路径。
  const createAndBind = async (targetWorkspacePath?: string): Promise<string | null> => {
    const latest = useCanvasStore.getState().activeArtifact;
    if (!latest || latest.type !== "chat") return null;
    const created = await sessionsApi.create(targetWorkspacePath ?? resolvedWorkspacePath);
    boundSessionIdRef.current = created.id;
    selfBoundRef.current = { artifactId: latest.id, sessionId: created.id };
    setArtifact({
      ...latest,
      content: JSON.stringify({ sessionId: created.id }),
    });
    setRuntime((prev) => ({ ...prev, messages: [], pendingApprovals: [], activeQuestion: null }));
    setBoundSessionId(created.id);
    return created.id;
  };

  const handleSend = async (suggestionText?: string, sessionIdOverride?: string) => {
    const text = (suggestionText ?? input).trim();
    if (!text) return;
    // 未配置对话模型前置校验（UX 报告 P0-4，缺陷④）：与主聊天同策略，发送最前置
    // 判定可用对话模型并 toast 引导跳转模型引擎页。必须先于「无绑定会话 →
    // createAndBind」——无默认模型时建会话必失败早退，后置校验会让发送静默无效；
    // 排队（回合运行中）不拦截。
    if (!runtime.isLoading) {
      const guide = await resolveChatModelGuard(selectedModel || undefined);
      if (guide) {
        useToastStore.getState().addToast("warning", "尚未配置可用模型", guide);
        useAppViewStore.getState().openSettingsTab("model");
        return;
      }
    }
    let sessionId: string | null = sessionIdOverride ?? boundSessionId;
    if (!sessionId) {
      const created = await createAndBind();
      sessionId = created;
    }
    if (!sessionId) return;

    const userMsg: Message = {
      id: nextId("canvas-msg"),
      role: "user",
      content: text,
      timestamp: new Date().toISOString(),
      sessionId,
      model: selectedModel || undefined,
    };
    // 会话占用态在乐观置位前捕获：运行中提交 = 排队（等待会话结束后自动发送）；
    // 插话（中断当前会话并立即发送）仅经 QueueDock 推送按钮触发。
    const wasBusy = runtime.isLoading;
    setRuntime((prev) => ({
      ...prev,
      messages: [...prev.messages, userMsg],
      isLoading: true,
      runningSessions: [...prev.runningSessions, sessionId],
    }));
    setInput("");
    try {
      const resp = await sessionsApi.send(sessionId, text, {
        model: selectedModel || undefined,
        mode: wasBusy ? "queue" : undefined,
      });
      // D3 身份统一：item_id 与 input_queued 广播同 id，按 id 幂等收敛——广播先到
      // 时 reducer 已按服务端 id 补插，本地乐观气泡移除；否则绑定 item_id（转正由
      // input_injected 定位）。
      if (resp?.item_id) {
        setRuntime((prev) => ({
          ...prev,
          messages: prev.messages.some((m) => m.steerItemId === resp.item_id)
            ? prev.messages.filter((m) => m.id !== userMsg.id)
            : prev.messages.map((m) =>
                m.id === userMsg.id
                  ? {
                      ...m,
                      steerState: "queued" as const,
                      steerItemId: resp.item_id,
                      steerChannel: "queue" as const,
                    }
                  : m,
              ),
        }));
      }
      void useChatStore.getState().refreshSessions();
    } catch (err) {
      console.error("[CanvasChatView] 发送失败:", err);
      setRuntime((prev) => ({
        ...prev,
        isLoading: false,
        runningSessions: prev.runningSessions.filter((id) => id !== sessionId),
      }));
    }
  };

  const handleStop = async () => {
    if (!boundSessionId) return;
    try {
      await sessionsApi.interrupt(boundSessionId);
    } catch (err) {
      console.error("[CanvasChatView] 停止失败:", err);
    }
    setRuntime((prev) => ({ ...prev, isLoading: false }));
    // keepInbox（对齐后端 cancel_run 保留语义）：提示排队内容未被丢弃。
    const pendingCount = runtime.messages.filter(
      (m) => m.steerState === "queued" && m.sessionId === boundSessionId,
    ).length;
    if (pendingCount > 0) {
      useToastStore
        .getState()
        .addToast("info", "已中断", `${pendingCount} 条待处理消息已保留，将在下次对话时继续处理`);
    }
  };

  const handleNewSession = () => {
    if (!activeArtifact || activeArtifact.type !== "chat") return;
    setIsBinding(true);
    void createAndBind()
      .catch((err) => console.error("[CanvasChatView] 新建会话失败:", err))
      .finally(() => setIsBinding(false));
  };

  // 欢迎卡片点击（对齐主界面 ChatView 的 onSuggestionClick 语义）：
  // 卡片带归属工作空间且与当前不同 → 在该工作空间新建会话并发送；否则沿用当前会话。
  const handleSuggestionClick = async (text: string, targetWorkspacePath?: string | null) => {
    const target = targetWorkspacePath ? normalizePath(targetWorkspacePath) : "";
    const current = resolvedWorkspacePath ? normalizePath(resolvedWorkspacePath) : "";
    if (!target || target === current) {
      await handleSend(text);
      return;
    }
    setIsBinding(true);
    try {
      const created = await createAndBind(target);
      if (!created) return;
      // 同步输入区工作空间选择，避免画布内显示的工作空间与会话实际归属不一致。
      const ws = workspaces.find((w) => normalizePath(w.path) === target);
      if (ws) setCurrentWorkspace(ws.id);
      await handleSend(text, created);
    } catch (err) {
      console.error("[CanvasChatView] 跨工作空间发送失败:", err);
      useToastStore.getState().addToast("error", "发送失败", err instanceof Error ? err.message : String(err));
    } finally {
      setIsBinding(false);
    }
  };

  const submitApproval = async (reply: ApprovalReply) => {
    try {
      if (reply.plan !== undefined) {
        await approvalApi.planReply({
          session_id: reply.session_id,
          plan: reply.plan,
          verdict: reply.verdict,
          mode: reply.mode,
          feedback: reply.feedback,
        });
      } else {
        await approvalApi.reply(reply);
      }
    } catch (err) {
      console.error("[CanvasChatView] 审批失败:", err);
      // 回填失败明示原因（UX 缺陷②）：轮次已停止/并发已处理时未决表已清，命令并未执行。
      const status = (err as Error & { status?: number }).status;
      const message = err instanceof Error ? err.message : String(err);
      if (status === 404 || message.includes("no pending approval")) {
        useToastStore.getState().addToast("warning", "该轮次已中止", "会话已停止或该审批已被处理，此命令未执行。");
      } else {
        useToastStore.getState().addToast("error", "审批提交失败", message || "请稍后重试");
      }
    }
    // 乐观精确收卡：只关本次提交对应的卡（其余在途卡由 WS `approval_resolved`
    // 事件逐卡收口），不再全量置 resolved 误杀其它待审批卡。
    setRuntime((prev) => resolveApprovalCards(prev, reply));
  };

  const submitQuestionAnswer = async (answer: string) => {
    const active = runtime.activeQuestion;
    if (!boundSessionId || !active) return;
    try {
      await questionApi.answer({
        session_id: boundSessionId,
        tool_call_id: active.tool_call_id,
        answer,
      });
    } catch (err) {
      console.error("[CanvasChatView] 提问回填失败:", err);
    }
    // 内联工具消息的收尾（content / question 字段）统一由 tool_end 事件写入
    //（对齐 chatStore.submitQuestionAnswer，R#7）。
    setRuntime((prev) => ({ ...prev, activeQuestion: null }));
  };

  // queued 插话取消/编辑：直接操作本地 runtime.messages + sessionsApi（画布标签
  // 独立会话，不经过全局 chatStore，避免跨 store 误删主对话消息）。
  const handleCancelSteering = async (sessionId: string, msgId: string, itemId: string) => {
    const snapshot = runtime.messages.find((m) => m.id === msgId);
    setRuntime((prev) => ({ ...prev, messages: prev.messages.filter((m) => m.id !== msgId) }));
    try {
      await sessionsApi.cancelSteering(sessionId, itemId);
    } catch (err) {
      console.error("[CanvasChatView] cancelSteering 失败:", err);
      if (snapshot) {
        setRuntime((prev) => ({ ...prev, messages: [...prev.messages, snapshot] }));
      }
      useToastStore.getState().addToast("error", "取消失败", "该插话已注入或不存在");
    }
  };

  const handleEditSteering = async (sessionId: string, msgId: string, itemId: string, text: string) => {
    const snapshot = runtime.messages.find((m) => m.id === msgId);
    setRuntime((prev) => ({
      ...prev,
      messages: prev.messages.map((m) => (m.id === msgId ? { ...m, content: text } : m)),
    }));
    try {
      await sessionsApi.updateSteering(sessionId, itemId, text);
    } catch (err) {
      console.error("[CanvasChatView] editSteering 失败:", err);
      if (snapshot) {
        setRuntime((prev) => ({
          ...prev,
          messages: prev.messages.map((m) => (m.id === msgId ? snapshot : m)),
        }));
      }
      useToastStore.getState().addToast("error", "编辑失败", "该插话已注入或不存在");
    }
  };

  // 终态卡灰显（阶段 C）：不再过滤 resolved，由 ApprovalCard 渲染灰显留痕。
  const pendingApprovals = runtime.pendingApprovals;

  // 待处理消息（steerState === "queued"）：输入区上方 QueueDock 的数据源。
  const pendingSteers = useMemo(
    () => runtime.messages.filter((m) => m.steerState === "queued"),
    [runtime.messages],
  );

  const handlePromoteSteering = async (sessionId: string, msgId: string, itemId: string) => {
    // 插话发送：中断当前会话并立即发送该条排队消息（与 chatStore.steerNow 同构）。
    // 1) 先移出队列防中断后 follow-up 重复消费（失败继续，消息文本在手）；
    // 2) 中断当前 run（keepInbox 保留其余排队条目）；
    // 3) 立即发送：run 未完全结束时走排队分支，由 run 结束时自动接续。
    const msg = runtime.messages.find((m) => m.id === msgId);
    if (!msg) return;
    try {
      await sessionsApi.cancelSteering(sessionId, itemId);
    } catch (err) {
      console.error("[CanvasChatView] steerNow 移除队列条目失败（继续发送）:", err);
    }
    setRuntime((prev) => ({ ...prev, messages: prev.messages.filter((m) => m.id !== msgId) }));
    if (runtime.isLoading) {
      await sessionsApi.interrupt(sessionId).catch((err) => console.error("[CanvasChatView] interrupt 失败:", err));
      setRuntime((prev) => ({ ...prev, isLoading: false }));
    }
    await handleSend(msg.content);
  };

  return (
    <div className="flex h-full min-h-0 flex-col bg-[var(--color-bg-app)] theme-transition">
      <div className="flex h-11 shrink-0 items-center justify-between border-b border-[var(--color-border-default)] bg-[var(--color-bg-panel)] px-3">
        <div className="flex min-w-0 items-center gap-2 text-sm font-semibold text-[var(--color-text-primary)]">
          <MessageSquare size={16} className="text-[var(--color-accent)]" />
          <span className="truncate">{activeArtifact?.title || "新会话"}</span>
        </div>
        <Tooltip content="在当前标签中新建会话" side="bottom">
          <button
            type="button"
            onClick={handleNewSession}
            disabled={isBinding}
            aria-label="在当前标签中新建会话"
            className="inline-flex h-7 items-center gap-1.5 rounded-md border border-[var(--color-border-default)] px-2 text-xs font-medium text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] disabled:opacity-50"
          >
            <Plus size={14} />
            新建
          </button>
        </Tooltip>
      </div>

      {(runtime.isLoading || isBinding) && (
        <div className="flex items-center gap-2 border-b border-[var(--color-border-default)] bg-[var(--color-bg-panel)] px-4 py-1.5 text-11 text-[var(--color-text-tertiary)]">
          <Loader2 size={12} className="animate-spin" />
          {isBinding ? "正在准备会话…" : "正在生成…"}
        </div>
      )}

      <MessageList
        messages={runtime.messages}
        isLoading={runtime.isLoading}
        onSuggestionClick={(t, ws) => void handleSuggestionClick(t, ws)}
        approvals={pendingApprovals}
        onSubmitApproval={submitApproval}
        sessionId={boundSessionId ?? undefined}
        onCancelSteering={handleCancelSteering}
        onEditSteering={handleEditSteering}
      />

      {/* 待处理消息坞（QueueDock）：输入区上方集中管理排队消息（插话/排队双通道），
          支持编辑 / 删除 / 排队提升为插话。 */}
      <QueueDock
        items={pendingSteers}
        running={runtime.isLoading}
        onEdit={(msgId, itemId, text) => void handleEditSteering(boundSessionId ?? "", msgId, itemId, text)}
        onDelete={(msgId, itemId) => void handleCancelSteering(boundSessionId ?? "", msgId, itemId)}
        onPromote={(msgId, itemId) => void handlePromoteSteering(boundSessionId ?? "", msgId, itemId)}
      />

      {runtime.activeQuestion && (
        <div className="shrink-0 pt-2">
          <QuestionPopover
            message={runtime.activeQuestion.message}
            schema={runtime.activeQuestion.schema}
            onSubmit={(data) => submitQuestionAnswer(JSON.stringify(data))}
            onCancel={() => submitQuestionAnswer(JSON.stringify({ cancelled: true }))}
          />
        </div>
      )}

      {/* 与主界面一致：仅做 shrink-0 包裹。MessageInput 自带 px-5/lg:px-8/pb-4/pt-2；
          不加 border/bg —— .omnibox 的彩虹边是 z-index 负层级伪元素，会被中间层
          不透明背景盖住（isolate 使本层成为 stacking context，伪元素绘制在其背景之上）。 */}
      <div className="shrink-0 isolate">
        <MessageInput
          input={input}
          setInput={setInput}
          onSend={() => void handleSend()}
          onStop={() => void handleStop()}
          isLoading={runtime.isLoading}
          selectedModel={selectedModel}
          onModelChange={setSelectedModel}
          selectedWorkspace={selectedWorkspace}
          onWorkspaceChange={(ws) => {
            setCurrentWorkspace(ws?.id ?? null);
          }}
        />
      </div>
    </div>
  );
}

/** 后端 MessageDto → 前端 Message 字段映射（与 chatStore.toMessage 对齐）。 */
function toMessage(dto: MessageDto): Message {
  // 错误通知（引擎落盘的 error notice）→ 与 live 折叠产物同构的 tool 错误行（对齐 chatStore.toMessage）。
  if (dto.role === "notice" && dto.notice?.kind === "error") {
    return {
      id: dto.id,
      role: "tool",
      content: `发生错误：${dto.notice.text}`,
      timestamp: dto.timestamp,
      sessionId: dto.session_id,
      toolStatus: "error",
    };
  }
  // TodoWrite（R#8）与 AskUserQuestion（R#7）：历史回读与 live 折叠产物同构
  //（对齐 chatStore.toMessage，共用同一 helper）。
  let content = dto.content;
  if (dto.tool_name === "TodoWrite") {
    const todos = todoListOf(dto.tool_args, dto.content);
    if (todos) content = todoSummary(todos);
  }
  return {
    id: dto.id,
    role: dto.role as Message["role"],
    content,
    timestamp: dto.timestamp,
    sessionId: dto.session_id,
    toolName: dto.tool_name,
    toolStatus: dto.tool_status,
    toolArgs: dto.tool_args,
    question: dto.tool_name === "AskUserQuestion" ? messageQuestion(dto.content) : undefined,
    model: dto.model,
    thinking: dto.thinking,
    subagent: dto.subagent
      ? {
          label: dto.subagent.label,
          agent_id: dto.subagent.agent_id,
          result: dto.subagent.result,
          // sidechain 历史与主会话同构：递归复用同一映射（嵌套 spawn 亦展开）。
          history: dto.subagent.history?.map(toMessage),
        }
      : undefined,
    notice: dto.notice,
    images: dto.images?.length ? dto.images : undefined,
    attachments: dto.attachments?.map((a) => ({
      id: a.id,
      name: a.name,
      path: a.path,
      type: a.type,
      mimeType: a.type,
      url: a.path?.startsWith("data:") ? a.path : a.path ? `file://${a.path}` : undefined,
    })),
  };
}
