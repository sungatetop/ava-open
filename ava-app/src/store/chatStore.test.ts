//! `chatStore` 关键行为冒烟测试：锁定会话生命周期、历史分页、插话回滚与
//! 中断收尾的可观察行为，作为 P1-2 拆分（纯移动式抽出切片）前后行为不变的护栏。
//! 所有后端交互经 `vi.mock` 替换为内存桩，禁止真实网络（见 `src/test/setup.ts`）。

import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Message } from "../types/chat";

vi.mock("../api/sessions", () => ({
  sessionsApi: {
    list: vi.fn(),
    create: vi.fn(),
    messagesPage: vi.fn(),
    running: vi.fn(),
    getTodos: vi.fn(),
    getContextUsage: vi.fn(),
    getApprovals: vi.fn(),
    getQueue: vi.fn(),
    getAgent: vi.fn(),
    delete: vi.fn(),
    archive: vi.fn(),
    unarchive: vi.fn(),
    rename: vi.fn(),
    send: vi.fn(),
    interrupt: vi.fn(),
    cancelSteering: vi.fn(),
    updateSteering: vi.fn(),
    setModelSelection: vi.fn(),
  },
}));

vi.mock("../api/workspaces", () => ({
  workspacesApi: { list: vi.fn(), create: vi.fn(), setActive: vi.fn() },
}));

vi.mock("../api/changes", () => ({
  changesApi: { list: vi.fn(), summary: vi.fn(), fileDiff: vi.fn() },
}));

vi.mock("../api/approvals", () => ({ approvalApi: { reply: vi.fn() } }));
vi.mock("../api/questions", () => ({ questionApi: { answer: vi.fn() } }));
vi.mock("../api/goal", () => ({
  goalApi: { get: vi.fn(), set: vi.fn(), edit: vi.fn(), clear: vi.fn() },
}));

vi.mock("../events", () => ({
  connectEvents: vi.fn(),
  connectGlobalEvents: vi.fn(),
}));

vi.mock("@tauri-apps/plugin-opener", () => ({ openPath: vi.fn() }));
vi.mock("../utils/browserCommandHandler", () => ({ handleBrowserCmdRequest: vi.fn() }));
vi.mock("../components/notification/osNotice", () => ({ maybeSendOsNotice: vi.fn() }));
vi.mock("./modelCatalogStore", () => ({ resolveChatModelGuard: vi.fn() }));

import { sessionsApi, type SessionDto } from "../api/sessions";
import { changesApi } from "../api/changes";
import { goalApi } from "../api/goal";
import { connectEvents, type EventConnection } from "../events";
import { resolveChatModelGuard } from "./modelCatalogStore";
import { useChatStore } from "./chatStore";
import { useToastStore } from "./toastStore";

const TURNS_PER_PAGE = 10;

function session(id: string): SessionDto {
  return {
    id,
    title: id,
    workspace_id: "ws-1",
    workspace_path: "c:/ws",
    session_type: "main",
    updated_at: "2026-01-01T00:00:00.000Z",
  };
}

function message(id: string, over: Partial<Message> = {}): Message {
  return {
    id,
    role: "user",
    content: id,
    timestamp: "2026-01-01T00:00:00.000Z",
    sessionId: "s1",
    ...over,
  };
}

/** 单条历史回读 DTO（`toMessages` 的最小合法输入）。 */
function dto(id: string) {
  return {
    id,
    role: "user",
    content: id,
    timestamp: "2026-01-01T00:00:00.000Z",
    session_id: "s1",
  };
}

/** 每个用例从干净的 store 与桩返回值开始，避免跨用例状态泄漏。 */
function resetStore(over: Partial<Parameters<typeof useChatStore.setState>[0]> = {}) {
  useChatStore.setState({
    messages: [],
    sessions: [],
    workspaces: [],
    currentSessionId: null,
    currentWorkspaceId: null,
    isLoading: false,
    isSessionLoading: false,
    hasMoreOlder: false,
    loadingOlder: false,
    oldestLoadedId: null,
    runningSessions: [],
    pendingApprovals: [],
    activeQuestion: null,
    contextUsage: null,
    sessionUsage: null,
    compacting: false,
    compactionSource: null,
    turnDeliverables: {},
    changesByTurn: {},
    activeAgent: null,
    todos: [],
    selectedModel: "",
    modelSelections: {},
    ...over,
  });
  useToastStore.setState({ toasts: [] });
}

beforeEach(() => {
  vi.clearAllMocks();
  // 命令式桩默认值：一次切会话所需的全部并发拉取都返回空态。
  vi.mocked(sessionsApi.running).mockResolvedValue({ session_ids: [] });
  vi.mocked(sessionsApi.messagesPage).mockResolvedValue({ messages: [], has_more: false });
  vi.mocked(sessionsApi.getTodos).mockResolvedValue({ todos: [] });
  vi.mocked(sessionsApi.getContextUsage).mockResolvedValue({ context_usage: null });
  vi.mocked(sessionsApi.getApprovals).mockResolvedValue({ events: [] });
  vi.mocked(sessionsApi.getQueue).mockResolvedValue({ entries: [] });
  vi.mocked(sessionsApi.getAgent).mockResolvedValue({
    sessionId: "s1",
    agent: null,
    isMain: true,
  });
  vi.mocked(sessionsApi.delete).mockResolvedValue(undefined);
  vi.mocked(sessionsApi.archive).mockResolvedValue(session("s1"));
  vi.mocked(sessionsApi.send).mockResolvedValue({ ok: true });
  vi.mocked(changesApi.list).mockResolvedValue([]);
  vi.mocked(goalApi.get).mockResolvedValue({ ok: true, goal: null, ref: null });
  vi.mocked(resolveChatModelGuard).mockResolvedValue(null);
  vi.mocked(connectEvents).mockImplementation(
    () => ({ close: vi.fn(), connected: () => true }) as unknown as EventConnection,
  );
  resetStore();
});

describe("switchSession 运行态恢复（§9-2 压缩态自愈）", () => {
  it("session_phases=compacting 时只恢复压缩态，不置 isLoading，并补插压缩分隔线", async () => {
    resetStore({ sessions: [session("s1")] });
    vi.mocked(sessionsApi.running).mockResolvedValue({
      session_ids: ["s1"],
      session_phases: { s1: "compacting" },
    });

    await useChatStore.getState().switchSession("s1");

    const state = useChatStore.getState();
    expect({ compacting: state.compacting, isLoading: state.isLoading }).toEqual({
      compacting: true,
      isLoading: false,
    });
    expect(state.messages).toEqual([
      expect.objectContaining({
        role: "notice",
        notice: expect.objectContaining({ kind: "compact_running" }),
      }),
    ]);
  });

  it("仅 session_ids 命中时恢复回合运行态（isLoading=true，无压缩卡片）", async () => {
    resetStore({ sessions: [session("s1")] });
    vi.mocked(sessionsApi.running).mockResolvedValue({ session_ids: ["s1"] });

    await useChatStore.getState().switchSession("s1");

    const state = useChatStore.getState();
    expect({ compacting: state.compacting, isLoading: state.isLoading }).toEqual({
      compacting: false,
      isLoading: true,
    });
    expect(state.messages).toEqual([]);
  });

  it("running 拉取失败时回退本地 runningSessions 集合", async () => {
    resetStore({ sessions: [session("s1")], runningSessions: ["s1"] });
    vi.mocked(sessionsApi.running).mockRejectedValue(new Error("network down"));

    await useChatStore.getState().switchSession("s1");

    expect(useChatStore.getState().isLoading).toBe(true);
  });

  it("拉取失败时消息区回到空态且分页态重置（不残留旧会话游标）", async () => {
    resetStore({
      sessions: [session("s1")],
      messages: [message("old")],
      hasMoreOlder: true,
      oldestLoadedId: "old",
    });
    vi.mocked(sessionsApi.messagesPage).mockRejectedValue(new Error("boom"));

    await useChatStore.getState().switchSession("s1");

    const state = useChatStore.getState();
    expect({
      messages: state.messages,
      hasMoreOlder: state.hasMoreOlder,
      oldestLoadedId: state.oldestLoadedId,
      isSessionLoading: state.isSessionLoading,
    }).toEqual({ messages: [], hasMoreOlder: false, oldestLoadedId: null, isSessionLoading: false });
  });
});

describe("loadOlderMessages 游标分页", () => {
  it("按 oldestLoadedId 作 before 游标，返回页前插并推进游标", async () => {
    resetStore({
      currentSessionId: "s1",
      messages: [message("m2")],
      hasMoreOlder: true,
      oldestLoadedId: "m2",
    });
    vi.mocked(sessionsApi.messagesPage).mockResolvedValue({
      messages: [dto("m1")],
      has_more: false,
    });

    await useChatStore.getState().loadOlderMessages();

    const state = useChatStore.getState();
    expect(sessionsApi.messagesPage).toHaveBeenCalledWith("s1", {
      limit: TURNS_PER_PAGE,
      before: "m2",
    });
    expect(state.messages.map((m) => m.id)).toEqual(["m1", "m2"]);
    expect({
      hasMoreOlder: state.hasMoreOlder,
      oldestLoadedId: state.oldestLoadedId,
      loadingOlder: state.loadingOlder,
    }).toEqual({ hasMoreOlder: false, oldestLoadedId: "m1", loadingOlder: false });
  });

  it("返回页与已知内容完全重叠时用页首消息校正游标重试一次", async () => {
    resetStore({
      currentSessionId: "s1",
      messages: [message("m2")],
      hasMoreOlder: true,
      oldestLoadedId: "m2",
    });
    vi.mocked(sessionsApi.messagesPage)
      .mockResolvedValueOnce({ messages: [dto("m2")], has_more: true })
      .mockResolvedValueOnce({ messages: [dto("m1")], has_more: true });

    await useChatStore.getState().loadOlderMessages();

    expect(sessionsApi.messagesPage).toHaveBeenCalledTimes(2);
    expect(useChatStore.getState().messages.map((m) => m.id)).toEqual(["m1", "m2"]);
  });

  it("请求期间会话已切换时丢弃过期响应，不回写消息与游标", async () => {
    resetStore({
      currentSessionId: "s1",
      messages: [message("m2")],
      hasMoreOlder: true,
      oldestLoadedId: "m2",
    });
    let resolvePage: (v: { messages: ReturnType<typeof dto>[]; has_more: boolean }) => void = () => {};
    vi.mocked(sessionsApi.messagesPage).mockReturnValue(
      new Promise((resolve) => {
        resolvePage = resolve;
      }),
    );

    const pending = useChatStore.getState().loadOlderMessages();
    // 模拟期间切到另一会话（switchSession 会重置分页态与消息）。
    useChatStore.setState({ currentSessionId: "s2", messages: [] });
    resolvePage({ messages: [dto("m1")], has_more: true });
    await pending;

    // 早退发生在任何 set 之前：旧会话的游标原样保留（不回写本页首条 m1），
    // 消息区保持切换后的空态。
    const state = useChatStore.getState();
    expect({ messages: state.messages, oldestLoadedId: state.oldestLoadedId }).toEqual({
      messages: [],
      oldestLoadedId: "m2",
    });
  });

  it("分页失败时复位 loadingOlder 并提示错误", async () => {
    resetStore({
      currentSessionId: "s1",
      messages: [message("m2")],
      hasMoreOlder: true,
      oldestLoadedId: "m2",
    });
    vi.mocked(sessionsApi.messagesPage).mockRejectedValue(new Error("boom"));

    await useChatStore.getState().loadOlderMessages();

    expect(useChatStore.getState().loadingOlder).toBe(false);
    expect(useToastStore.getState().toasts).toEqual([
      expect.objectContaining({ type: "error", title: "加载更早消息失败" }),
    ]);
  });
});

describe("deleteSession / archiveSession 列表收边", () => {
  it("删除当前会话后关闭其连接并切到列表首个会话", async () => {
    // 连接池是模块级 Map（跨用例共享），这里用独立 id 保证本用例首次订阅建连。
    const connection = { close: vi.fn(), connected: () => true };
    vi.mocked(connectEvents).mockReturnValue(connection as unknown as EventConnection);
    resetStore({ sessions: [session("del-1"), session("del-2")] });
    await useChatStore.getState().switchSession("del-1");
    expect(connectEvents).toHaveBeenCalledTimes(1);

    await useChatStore.getState().deleteSession("del-1");

    const state = useChatStore.getState();
    expect(connection.close).toHaveBeenCalled();
    expect(state.sessions.map((s) => s.id)).toEqual(["del-2"]);
    expect(state.currentSessionId).toBe("del-2");
  });

  it("删除非当前会话时不动 currentSessionId", async () => {
    resetStore({ sessions: [session("s1"), session("s2")], currentSessionId: "s2" });

    await useChatStore.getState().deleteSession("s1");

    expect(useChatStore.getState().currentSessionId).toBe("s2");
    expect(useChatStore.getState().sessions.map((s) => s.id)).toEqual(["s2"]);
  });

  it("归档失败时保留列表与当前会话，并提示错误", async () => {
    resetStore({ sessions: [session("s1"), session("s2")], currentSessionId: "s1" });
    vi.mocked(sessionsApi.archive).mockRejectedValue(new Error("boom"));

    await useChatStore.getState().archiveSession("s1");

    const state = useChatStore.getState();
    expect(state.sessions.map((s) => s.id)).toEqual(["s1", "s2"]);
    expect(state.currentSessionId).toBe("s1");
    expect(useToastStore.getState().toasts).toEqual([
      expect.objectContaining({ type: "error", title: "归档失败" }),
    ]);
  });

  it("归档成功时移出主列表并提示可恢复", async () => {
    resetStore({ sessions: [session("s1"), session("s2")], currentSessionId: "s1" });

    await useChatStore.getState().archiveSession("s1");

    const state = useChatStore.getState();
    expect(state.sessions.map((s) => s.id)).toEqual(["s2"]);
    expect(state.currentSessionId).toBe("s2");
    expect(useToastStore.getState().toasts).toEqual([
      expect.objectContaining({ type: "info", title: "会话已归档" }),
    ]);
  });
});

describe("steering 乐观更新与回滚", () => {
  it("cancelSteering 失败时把气泡放回列表并提示", async () => {
    const queued = message("q1", { steerState: "queued", steerItemId: "item-1" });
    resetStore({ currentSessionId: "s1", messages: [queued] });
    vi.mocked(sessionsApi.cancelSteering).mockRejectedValue(new Error("409"));

    await useChatStore.getState().cancelSteering("s1", "q1", "item-1");

    expect(useChatStore.getState().messages).toEqual([queued]);
    expect(useToastStore.getState().toasts).toEqual([
      expect.objectContaining({ type: "error", title: "取消失败" }),
    ]);
  });

  it("cancelSteering 成功时气泡保持在乐观删除后的状态", async () => {
    resetStore({
      currentSessionId: "s1",
      messages: [message("q1", { steerState: "queued", steerItemId: "item-1" })],
    });
    vi.mocked(sessionsApi.cancelSteering).mockResolvedValue(undefined);

    await useChatStore.getState().cancelSteering("s1", "q1", "item-1");

    expect(useChatStore.getState().messages).toEqual([]);
  });

  it("editSteering 失败时回滚到原文本并提示", async () => {
    resetStore({
      currentSessionId: "s1",
      messages: [message("q1", { content: "原文本", steerState: "queued" })],
    });
    vi.mocked(sessionsApi.updateSteering).mockRejectedValue(new Error("409"));

    await useChatStore.getState().editSteering("s1", "q1", "item-1", "新文本");

    expect(useChatStore.getState().messages[0].content).toBe("原文本");
    expect(useToastStore.getState().toasts).toEqual([
      expect.objectContaining({ type: "error", title: "编辑失败" }),
    ]);
  });

  it("steerNow 先移除队列条目，再以 force 通道单次发送原文", async () => {
    const sendMessage = vi.fn().mockResolvedValue(undefined);
    resetStore({
      currentSessionId: "s1",
      messages: [message("q1", { content: "插话内容", steerState: "queued" })],
      sendMessage,
    });
    vi.mocked(sessionsApi.cancelSteering).mockResolvedValue(undefined);

    await useChatStore.getState().steerNow("s1", "q1", "item-1");

    expect(sessionsApi.cancelSteering).toHaveBeenCalledWith("s1", "item-1");
    expect(sendMessage).toHaveBeenCalledWith("插话内容", undefined, { force: true });
    expect(useChatStore.getState().messages).toEqual([]);
  });

  it("steerNow 移除队列条目失败仍继续发送（消息文本在手，不阻塞用户）", async () => {
    const sendMessage = vi.fn().mockResolvedValue(undefined);
    resetStore({
      currentSessionId: "s1",
      messages: [message("q1", { content: "插话内容" })],
      sendMessage,
    });
    vi.mocked(sessionsApi.cancelSteering).mockRejectedValue(new Error("409"));

    await useChatStore.getState().steerNow("s1", "q1", "item-1");

    expect(sendMessage).toHaveBeenCalledWith("插话内容", undefined, { force: true });
  });
});

describe("stopTask 中断本地收尾", () => {
  it("中断后把仍 running 的工具行置 interrupted 并清空流式参数", async () => {
    resetStore({
      currentSessionId: "s1",
      isLoading: true,
      messages: [
        message("t1", { role: "tool", toolStatus: "running", streamingArgs: '{"a":' }),
        message("t2", { role: "tool", toolStatus: "success" }),
      ],
    });

    await useChatStore.getState().stopTask();

    const state = useChatStore.getState();
    expect(sessionsApi.interrupt).toHaveBeenCalledWith("s1");
    expect(state.isLoading).toBe(false);
    expect(state.messages.map((m) => m.toolStatus)).toEqual(["interrupted", "success"]);
    expect(state.messages[0].streamingArgs).toBeUndefined();
  });

  it("中断保留排队条目时提示待处理数量", async () => {
    resetStore({
      currentSessionId: "s1",
      isLoading: true,
      messages: [
        message("q1", { steerState: "queued", steerChannel: "queue" }),
        message("q2", { steerState: "queued", steerChannel: "queue" }),
      ],
    });

    await useChatStore.getState().stopTask();

    expect(useToastStore.getState().toasts).toEqual([
      expect.objectContaining({ type: "info", title: "已中断" }),
    ]);
  });

  it("无当前会话时直接返回，不调用中断接口", async () => {
    resetStore({ currentSessionId: null });

    await useChatStore.getState().stopTask();

    expect(sessionsApi.interrupt).not.toHaveBeenCalled();
  });
});
