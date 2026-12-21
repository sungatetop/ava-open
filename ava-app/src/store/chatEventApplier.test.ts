//! 投影层（事件折叠）单元测试：锁定 chatEventApplier 的纯函数行为，
//! 覆盖审批收卡、工具步进、压缩分隔线、子代理解析、事件分发与副作用推导。
//! 断言一律对整对象/整数组做深比较（项目规范 §5.3），避免逐字段漏检。

import { describe, expect, it } from "vitest";
import {
  chatEventEffects,
  compactRunningCard,
  hydratePendingRequests,
  hydrateQueuedMessages,
  noticeToMessage,
  parseSubagentAgentId,
  parseSubagentResultOutput,
  parseWorkflowRun,
  reduceChatEvent,
  resolveApprovalCards,
  upsertCompactDivider,
  type ChatRuntimeState,
} from "../store/chatEventApplier";
import type { EngineEvent } from "../types/engine";

const SID = "sess-1";

function emptyRuntime(): ChatRuntimeState {
  return {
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
}

const ctx = { sessionId: SID };

/** 顺序投递一批事件，返回最终运行态。 */
function reduceAll(state: ChatRuntimeState, events: EngineEvent[]): ChatRuntimeState {
  return events.reduce((acc, ev) => reduceChatEvent(acc, ev, ctx), state);
}

describe("resolveApprovalCards", () => {
  const permission: EngineEvent = {
    type: "permission_required",
    request: { tool_name: "Bash", arguments: { cmd: "ls" }, reason: "需要执行命令", tool_call_id: "call-1" },
  };
  const plan: EngineEvent = { type: "plan_proposed", plan: "先建目录再写文件" };
  const directory: EngineEvent = {
    type: "directory_requested",
    reason: "需要写文件",
    path: "/tmp/a",
    writable: true,
  };

  it("按 tool_call_id 精确移除命中卡，保留其余", () => {
    const state = { ...emptyRuntime(), pendingApprovals: [{ event: permission }, { event: plan }] };
    const next = resolveApprovalCards(state, {
      session_id: SID,
      decision: "once",
      tool_call_id: "call-1",
    });
    expect(next.pendingApprovals).toEqual([{ event: plan }]);
  });

  it("按 plan 文本精确移除命中卡", () => {
    const state = { ...emptyRuntime(), pendingApprovals: [{ event: permission }, { event: plan }] };
    const next = resolveApprovalCards(state, {
      session_id: SID,
      decision: "once",
      plan: "先建目录再写文件",
    });
    expect(next.pendingApprovals).toEqual([{ event: permission }]);
  });

  it("无键可匹配时保守全收", () => {
    const state = {
      ...emptyRuntime(),
      pendingApprovals: [{ event: permission }, { event: plan }, { event: directory }],
    };
    const next = resolveApprovalCards(state, { session_id: SID, decision: "deny" });
    expect(next.pendingApprovals).toEqual([]);
  });

  it("tool_call_id 不匹配时原样保留", () => {
    const state = { ...emptyRuntime(), pendingApprovals: [{ event: permission }] };
    const next = resolveApprovalCards(state, {
      session_id: SID,
      decision: "once",
      tool_call_id: "call-other",
    });
    expect(next.pendingApprovals).toEqual([{ event: permission }]);
  });

  it("plan 文本不匹配时原样保留", () => {
    const state = { ...emptyRuntime(), pendingApprovals: [{ event: plan }] };
    const next = resolveApprovalCards(state, {
      session_id: SID,
      decision: "once",
      plan: "另一份计划",
    });
    expect(next.pendingApprovals).toEqual([{ event: plan }]);
  });

  it("空审批栈下调用不改变状态（除引用外的深比较相等）", () => {
    const state = emptyRuntime();
    const next = resolveApprovalCards(state, { session_id: SID, decision: "once" });
    expect({ ...next, pendingApprovals: [] }).toEqual({ ...state, pendingApprovals: [] });
  });
});

describe("会话累计用量（step_end → sessionUsage）", () => {
  const usage = (input: number, read: number, write: number) => ({
    input_tokens: input,
    output_tokens: 10,
    cached_tokens: read + write,
    cache_read_tokens: read,
    cache_write_tokens: write,
    cost_usd: 0,
  });

  it("逐步逐桶累加，且无 assistant 可回填时累计仍生效", () => {
    const next = reduceAll(emptyRuntime(), [
      { type: "step_end", turn: 0, step: 1, usage: usage(100, 900, 40) },
      { type: "step_end", turn: 0, step: 2, usage: usage(200, 800, 60) },
    ]);
    expect(next.sessionUsage).toEqual({
      input_tokens: 300,
      output_tokens: 20,
      cached_tokens: 1800,
      cache_read_tokens: 1700,
      cache_write_tokens: 100,
      cost_usd: 0,
    });
    expect(next.messages).toEqual([]);
  });

  it("尚未产生用量时保持 null（chip 据此整块隐藏）", () => {
    expect(emptyRuntime().sessionUsage).toBeNull();
  });
});

describe("审批卡事件流（permission_required / approval_resolved）", () => {
  const permission: EngineEvent = {
    type: "permission_required",
    request: { tool_name: "Bash", arguments: {}, reason: "r", tool_call_id: "call-1" },
  };

  it("permission_required 入栈", () => {
    const next = reduceChatEvent(emptyRuntime(), permission, ctx);
    expect(next.pendingApprovals).toEqual([{ event: permission }]);
  });

  it("同一请求（同 tool_call_id）重复到达去重不叠加（ADR-018 D5）", () => {
    const next = reduceAll(emptyRuntime(), [permission, permission]);
    expect(next.pendingApprovals).toEqual([{ event: permission }]);
  });

  it("缺失 tool_call_id 的请求不做去重（仍逐次入栈）", () => {
    const noId: EngineEvent = {
      type: "permission_required",
      request: { tool_name: "Bash", arguments: {}, reason: "r" },
    };
    const next = reduceAll(emptyRuntime(), [noId, noId]);
    expect(next.pendingApprovals).toEqual([{ event: noId }, { event: noId }]);
  });

  it("多个请求并存时全部保留", () => {
    const second: EngineEvent = {
      type: "permission_required",
      request: { tool_name: "Write", arguments: {}, reason: "r2", tool_call_id: "call-2" },
    };
    const next = reduceAll(emptyRuntime(), [permission, second]);
    expect(next.pendingApprovals).toEqual([{ event: permission }, { event: second }]);
  });

  it("approval_resolved(approval) 按 key 移除单卡", () => {
    const second: EngineEvent = {
      type: "permission_required",
      request: { tool_name: "Write", arguments: {}, reason: "r2", tool_call_id: "call-2" },
    };
    const next = reduceAll(emptyRuntime(), [
      permission,
      second,
      { type: "approval_resolved", kind: "approval", key: "call-1", outcome: "approved" },
    ]);
    expect(next.pendingApprovals).toEqual([{ event: second }]);
  });

  it("approval_resolved(plan) 按 plan 文本移除", () => {
    const plan: EngineEvent = { type: "plan_proposed", plan: "P" };
    const next = reduceAll(emptyRuntime(), [
      plan,
      { type: "approval_resolved", kind: "plan", key: "P", outcome: "approved" },
    ]);
    expect(next.pendingApprovals).toEqual([]);
  });

  it("approval_resolved(directory) 按 path 移除", () => {
    const dir: EngineEvent = {
      type: "directory_requested",
      reason: "r",
      path: "/tmp/x",
      writable: false,
    };
    const next = reduceAll(emptyRuntime(), [
      dir,
      { type: "approval_resolved", kind: "directory", key: "/tmp/x", outcome: "denied" },
    ]);
    expect(next.pendingApprovals).toEqual([]);
  });

  it("approval_resolved(question) 只清 activeQuestion，不动审批栈", () => {
    const next = reduceAll(emptyRuntime(), [
      permission,
      { type: "question_requested", message: "选一个", schema: {}, tool_call_id: "q-1" },
      { type: "approval_resolved", kind: "question", key: "q-1", outcome: "answered" },
    ]);
    expect(next.activeQuestion).toBeNull();
    expect(next.pendingApprovals).toEqual([{ event: permission }]);
  });

  it("未知 kind 不误伤任何卡（question 走独立通道）", () => {
    const next = reduceAll(emptyRuntime(), [
      permission,
      { type: "approval_resolved", kind: "question", key: "call-1", outcome: "answered" },
    ]);
    expect(next.pendingApprovals).toEqual([{ event: permission }]);
  });
});

describe("工具步进（tool_start / tool_end / tool_call_start / tool_call_delta）", () => {
  const start: EngineEvent = {
    type: "tool_start",
    turn: 1,
    step: 1,
    call_id: "call-a",
    name: "Read",
    args: { file_path: "/a.txt" },
  };

  it("tool_start 建立运行行（含 toolName / toolArgs / running 态）", () => {
    const next = reduceChatEvent(emptyRuntime(), start, ctx);
    expect(next.messages).toHaveLength(1);
    expect(next.messages[0]).toMatchObject({
      role: "tool",
      toolName: "Read",
      toolArgs: { file_path: "/a.txt" },
      toolStatus: "running",
      sessionId: SID,
    });
  });

  it("无流式行时 tool_start 不回填 toolCallId（旧事件流兜底态）", () => {
    // 现状行为：toolCallId 仅在 tool_call_start 建行时写入；tool_start 新建行不带。
    // 结果归位依赖 tool_end 的工具名回退（下方用例锁定），此断言防止有人误以为
    // 运行行始终带 call_id 而在别处依赖。
    const next = reduceChatEvent(emptyRuntime(), start, ctx);
    expect(next.messages[0]?.toolCallId).toBeUndefined();
  });

  it("tool_end 成功时收尾为 success（正常流式路径）", () => {
    const next = reduceAll(emptyRuntime(), [
      { type: "tool_call_start", call_id: "call-a", name: "Read" },
      start,
      { type: "tool_end", turn: 1, step: 1, call_id: "call-a", name: "Read", is_error: false, result: "ok" },
    ]);
    expect(next.messages).toHaveLength(1);
    expect(next.messages[0]).toMatchObject({ toolStatus: "success", content: "ok", toolCallId: "call-a" });
  });

  it("tool_end 失败时标记 error 且保留原因（正常流式路径）", () => {
    const next = reduceAll(emptyRuntime(), [
      { type: "tool_call_start", call_id: "call-a", name: "Read" },
      start,
      {
        type: "tool_end",
        turn: 1,
        step: 1,
        call_id: "call-a",
        name: "Read",
        is_error: true,
        reason: "权限不足",
        result: null,
      },
    ]);
    expect(next.messages).toHaveLength(1);
    expect(next.messages[0]).toMatchObject({ toolStatus: "error", toolReason: "权限不足" });
  });

  it("【现状缺陷】无 tool_call_start 的 tool_start 行不被 tool_end 命中，永久停留 running", () => {
    // 已证实的语义缺口：tool_start 新建的行不写 toolCallId，而 tool_end 在
    // event.call_id 存在时只按 call_id 精确配对 ⇒ 非流式路径（无 tool_call_start）
    // 下收尾必然落空：updateMessage 无命中即原样返回，该行永久停留 running，
    // 结果内容整体丢失。当前所有真实链路都先发 tool_call_start，故未暴露；
    // P1-2 拆 applier 时应改为「tool_start 建行即回填 call_id」，此用例届时反向修正。
    const next = reduceAll(emptyRuntime(), [
      start,
      { type: "tool_end", turn: 1, step: 1, call_id: "call-a", name: "Read", is_error: false, result: "ok" },
    ]);
    expect(next.messages.map((m) => [m.toolStatus, m.content])).toEqual([
      ["running", "工具执行中：执行 Read"],
    ]);
  });

  it("缺 call_id 时按工具名回退配对", () => {
    const noId: EngineEvent = {
      type: "tool_start",
      turn: 1,
      step: 1,
      name: "Read",
      args: {},
    };
    const next = reduceAll(emptyRuntime(), [
      noId,
      { type: "tool_end", turn: 1, step: 1, name: "Read", is_error: false, result: "ok" },
    ]);
    expect(next.messages).toHaveLength(1);
    expect(next.messages[0]).toMatchObject({ toolStatus: "success" });
  });

  it("经 tool_call_start 建流式行后，并行同名调用按 call_id 各自收尾", () => {
    // 正常路径：LLM 流式生成参数 → tool_call_start 建行（带 call_id）→ tool_start
    // 复用该行 → tool_end 按 call_id 精确配对，同名并行调用互不覆盖。
    const next = reduceAll(emptyRuntime(), [
      { type: "tool_call_start", call_id: "call-a", name: "Read" },
      { type: "tool_call_start", call_id: "call-b", name: "Read" },
      start,
      { type: "tool_start", turn: 1, step: 2, call_id: "call-b", name: "Read", args: { file_path: "/b.txt" } },
      { type: "tool_end", turn: 1, step: 2, call_id: "call-b", name: "Read", is_error: false, result: "B" },
    ]);
    expect(next.messages.map((m) => [m.toolCallId, m.toolStatus])).toEqual([
      ["call-a", "running"],
      ["call-b", "success"],
    ]);
  });

  it("tool_call_start 仅登记流式参数行，不改变执行态", () => {
    const next = reduceChatEvent(
      emptyRuntime(),
      { type: "tool_call_start", call_id: "call-a", name: "WriteFile" },
      ctx,
    );
    expect(next.messages).toHaveLength(1);
    expect(next.messages[0]).toMatchObject({ toolCallId: "call-a", toolStatus: "running" });
  });

  it("tool_call_delta 累积参数流，tool_start 到达后清除", () => {
    const streaming = reduceAll(emptyRuntime(), [
      { type: "tool_call_start", call_id: "call-a", name: "WriteFile" },
      { type: "tool_call_delta", call_id: "call-a", delta: '{"file_path":', chars: 13 },
      { type: "tool_call_delta", call_id: "call-a", delta: '"/a.txt"}', chars: 21 },
    ]);
    expect(streaming.messages[0]?.streamingArgs).toBe('{"file_path":"/a.txt"}');

    const started = reduceChatEvent(
      streaming,
      { type: "tool_start", turn: 1, step: 1, call_id: "call-a", name: "WriteFile", args: { file_path: "/a.txt" } },
      ctx,
    );
    expect(started.messages[0]).toMatchObject({ streamingArgs: undefined, toolStatus: "running" });
  });
});

describe("压缩族（compaction_start / summary / end 与分隔线）", () => {
  it("compactRunningCard 按 source 区分自动/手动文案", () => {
    expect(compactRunningCard(SID, "manual")).toMatchObject({
      role: "notice",
      content: "历史对话压缩中",
      notice: { kind: "compact_running", compactSource: "manual" },
    });
    expect(compactRunningCard(SID, "auto")).toMatchObject({
      content: "正在自动压缩历史对话",
      notice: { kind: "compact_running", compactSource: "auto" },
    });
  });

  it("upsertCompactDivider 无运行标识时追加分隔线", () => {
    const next = upsertCompactDivider([], "compacted", "历史对话已压缩", SID);
    expect(next).toHaveLength(1);
    expect(next[0]).toMatchObject({ role: "notice", notice: { kind: "compacted" } });
  });

  it("upsertCompactDivider 命中 compact_running 时就地转正且 kind 保持", () => {
    const running = compactRunningCard(SID, "manual");
    const next = upsertCompactDivider([running], "compacted", "历史对话已压缩", SID, {
      pre: 900,
      post: 300,
    });
    expect(next).toHaveLength(1);
    expect(next[0]).toMatchObject({
      id: running.id,
      content: "历史对话已压缩",
      notice: {
        kind: "compact_running",
        text: "历史对话已压缩",
        compact: { pre: 900, post: 300 },
        compactSource: "manual",
      },
    });
  });

  it("从 compact_running 转正后再次调用仍只留一条（终态保持 compact_running，可被再次命中）", () => {
    const once = upsertCompactDivider([compactRunningCard(SID)], "compacted", "历史对话已压缩", SID);
    const twice = upsertCompactDivider(once, "compacted", "历史对话已压缩", SID);
    expect(twice).toHaveLength(1);
    expect(twice[0]).toMatchObject({ content: "历史对话已压缩", notice: { kind: "compact_running" } });
  });

  it("从空数组追加后再调用会追加第二条（非 compact_running 的终态不再被命中）", () => {
    // 现状行为：仅 compacting / compact_running 两种在途 kind 会被就地转正；
    // 已落地的 compacted 分隔线不会被二次命中。锁定该语义，避免「以为幂等」
    // 而在重放路径上依赖错误前提。
    const once = upsertCompactDivider([], "compacted", "历史对话已压缩", SID);
    const twice = upsertCompactDivider(once, "compacted", "历史对话已压缩", SID);
    expect(twice).toHaveLength(2);
    expect(twice.map((m) => m.notice?.kind)).toEqual(["compacted", "compacted"]);
  });

  it("overrides.id 贯通落盘 uuid（重读投影同 id 收敛）", () => {
    const next = upsertCompactDivider([], "compacted", "历史对话已压缩", SID, undefined, { id: "uuid-9" });
    expect(next[0]?.id).toBe("uuid-9");
  });

  it("compaction_start 进入压缩态并记录来源", () => {
    const next = reduceChatEvent(emptyRuntime(), { type: "compaction_start", source: "manual" }, ctx);
    expect(next).toMatchObject({ compacting: true, compactionSource: "manual" });
  });

  it("compaction_end 退出压缩态", () => {
    const next = reduceAll(emptyRuntime(), [
      { type: "compaction_start", source: "auto" },
      {
        type: "compaction_end",
        outcome: "completed",
        pre_compact_tokens: 1000,
        post_compact_tokens: 200,
        messages_summarized: 8,
      },
    ]);
    expect(next).toMatchObject({ compacting: false, compactionSource: null });
  });

  it("压缩中再次 compaction_start 不叠加状态（仍为单次在途）", () => {
    const next = reduceAll(emptyRuntime(), [
      { type: "compaction_start", source: "auto" },
      { type: "compaction_start", source: "manual" },
    ]);
    expect(next).toMatchObject({ compacting: true, compactionSource: "manual" });
  });

  // live 折叠产物必须与引擎落盘 notice 的 kind 同构（ava-server
  // session_run/compaction.rs 落盘 "compact_failed"），否则同一条失败分隔线
  // 刷新前后 kind 不同：刷新前 live 值、刷新后落盘值，两套分支永久共存。
  // 此处走无 in-flight 卡片的兜底追加路径（有卡片时 kind 保持 compact_running，
  // 由上方既有用例锁定）。
  it("compaction_end(failed) 兜底追加的 kind 与落盘权威值一致", () => {
    const next = reduceChatEvent(
      emptyRuntime(),
      {
        type: "compaction_end",
        outcome: "failed",
        pre_compact_tokens: 0,
        post_compact_tokens: 0,
        messages_summarized: 0,
        uuid: "uuid-f",
      },
      ctx,
    );
    expect(next.messages).toEqual([
      expect.objectContaining({
        id: "uuid-f",
        role: "notice",
        content: "历史对话压缩失败",
        notice: expect.objectContaining({ kind: "compact_failed", text: "历史对话压缩失败" }),
      }),
    ]);
  });

  it("compaction_end(cancelled) 兜底追加的 kind 与落盘权威值一致", () => {
    const next = reduceChatEvent(
      emptyRuntime(),
      {
        type: "compaction_end",
        outcome: "cancelled",
        pre_compact_tokens: 0,
        post_compact_tokens: 0,
        messages_summarized: 0,
      },
      ctx,
    );
    expect(next.messages).toEqual([
      expect.objectContaining({
        role: "notice",
        content: "压缩已中止",
        notice: expect.objectContaining({ kind: "compaction_cancelled", text: "压缩已中止" }),
      }),
    ]);
  });
});

describe("子代理结果解析", () => {
  it("parseSubagentAgentId 解析顶层 agentId", () => {
    expect(parseSubagentAgentId('{"output":"ok","agentId":"a-1"}')).toBe("a-1");
  });

  it("parseSubagentAgentId 解析 results[0].agentId", () => {
    expect(parseSubagentAgentId('{"results":[{"agentId":"a-2","output":"x"}]}')).toBe("a-2");
  });

  it("parseSubagentAgentId 剥离 [result of X] 尾部标记块", () => {
    expect(parseSubagentAgentId('{"agentId":"a-3"} [result of sub]')).toBe("a-3");
  });

  it("parseSubagentAgentId 对空值/非法 JSON/缺字段返回 undefined", () => {
    expect(parseSubagentAgentId(null)).toBeUndefined();
    expect(parseSubagentAgentId(undefined)).toBeUndefined();
    expect(parseSubagentAgentId("")).toBeUndefined();
    expect(parseSubagentAgentId("not json")).toBeUndefined();
    expect(parseSubagentAgentId('{"output":"ok"}')).toBeUndefined();
  });

  it("parseSubagentResultOutput 解析顶层 output", () => {
    expect(parseSubagentResultOutput('{"output":"结论","agentId":"a"}')).toBe("结论");
  });

  it("parseSubagentResultOutput 解析 results[0].output", () => {
    expect(parseSubagentResultOutput('{"results":[{"output":"第一条"}]}')).toBe("第一条");
  });

  it("parseSubagentResultOutput 非 JSON 时按原文返回", () => {
    expect(parseSubagentResultOutput("纯文本结果")).toBe("纯文本结果");
  });

  it("parseSubagentResultOutput 空值返回空串", () => {
    expect(parseSubagentResultOutput(null)).toBe("");
    expect(parseSubagentResultOutput(undefined)).toBe("");
  });

  it("parseWorkflowRun 解析 run_id 与 name", () => {
    expect(parseWorkflowRun('{"run_id":"r-1","name":"发布"}')).toEqual({ run_id: "r-1", name: "发布" });
  });

  it("parseWorkflowRun 缺 run_id 或非法 JSON 返回 undefined", () => {
    expect(parseWorkflowRun('{"name":"x"}')).toBeUndefined();
    expect(parseWorkflowRun("not json")).toBeUndefined();
    expect(parseWorkflowRun(null)).toBeUndefined();
  });
});

describe("事件分发与投影合并", () => {
  it("未知事件类型原样返回同一引用", () => {
    const state = emptyRuntime();
    const next = reduceChatEvent(
      state,
      { type: "hook_executed", hook_event: "PreToolUse", matcher: null, hook_count: 1, blocked: false, permission: null, error_count: 0, context_count: 0, duration_ms: 3 },
      ctx,
    );
    expect(next).toBe(state);
  });

  it("turn_start 追加 user 消息并置 loading", () => {
    const next = reduceChatEvent(emptyRuntime(), { type: "turn_start", input: "你好" }, ctx);
    expect(next.isLoading).toBe(true);
    expect(next.messages).toEqual([
      { id: next.messages[0]?.id, role: "user", content: "你好", timestamp: next.messages[0]?.timestamp, sessionId: SID },
    ]);
  });

  it("turn_start 空 input（goal 续跑）不追加空白气泡", () => {
    const next = reduceChatEvent(emptyRuntime(), { type: "turn_start", input: "" }, ctx);
    expect(next.messages).toEqual([]);
    expect(next.isLoading).toBe(true);
  });

  it("turn_start 对已存在的同文末条去重（桌面端已手动 push）", () => {
    const state: ChatRuntimeState = {
      ...emptyRuntime(),
      messages: [{ id: "u1", role: "user", content: "你好", timestamp: "2026-01-01T00:00:00.000Z", sessionId: SID }],
    };
    const next = reduceChatEvent(state, { type: "turn_start", input: "你好" }, ctx);
    expect(next.messages).toHaveLength(1);
  });

  it("turn_start 的 uuid 命中已有消息时不重复追加", () => {
    const state: ChatRuntimeState = {
      ...emptyRuntime(),
      messages: [{ id: "u1", role: "user", content: "旧文本", timestamp: "2026-01-01T00:00:00.000Z", sessionId: SID }],
    };
    const next = reduceChatEvent(state, { type: "turn_start", uuid: "u1", input: "旧文本" }, ctx);
    expect(next.messages).toHaveLength(1);
  });

  it("turn_start 回填乐观气泡 uuid（key 与历史条目对齐）", () => {
    const state: ChatRuntimeState = {
      ...emptyRuntime(),
      messages: [{ id: "local-1", role: "user", content: "你好", timestamp: "2026-01-01T00:00:00.000Z", sessionId: SID }],
    };
    const next = reduceChatEvent(state, { type: "turn_start", uuid: "uuid-1", input: "你好" }, ctx);
    expect(next.messages).toHaveLength(1);
    expect(next.messages[0]?.id).toBe("uuid-1");
  });

  it("run_end 收口 loading 并清空运行会话", () => {
    const next = reduceAll(emptyRuntime(), [
      { type: "turn_start", input: "hi" },
      {
        type: "run_end",
        outcome: "completed",
        iterations: 1,
        usage: { input_tokens: 1, output_tokens: 1, cached_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0, cost_usd: 0 },
      },
    ]);
    expect(next.isLoading).toBe(false);
  });

  it("message_upserted 按 id 幂等替换（重连重放不重复）", () => {
    const dto = {
      id: "m-1",
      role: "assistant",
      content: "第一次",
      timestamp: "2026-01-01T00:00:01.000Z",
      session_id: SID,
    };
    const once = reduceChatEvent(emptyRuntime(), { type: "message_upserted", message: dto }, ctx);
    const twice = reduceChatEvent(
      once,
      { type: "message_upserted", message: { ...dto, content: "第二次" } },
      ctx,
    );
    expect(twice.messages).toHaveLength(1);
    expect(twice.messages[0]).toMatchObject({ id: "m-1", content: "第二次" });
  });

  it("message_upserted 的隐藏审计 notice 被过滤（与 reload 同构）", () => {
    const next = reduceChatEvent(
      emptyRuntime(),
      {
        type: "message_upserted",
        message: {
          id: "n-1",
          role: "notice",
          content: "会话开始",
          timestamp: "2026-01-01T00:00:01.000Z",
          session_id: SID,
          notice: { kind: "session_start", text: "会话开始" },
        },
      },
      ctx,
    );
    expect(next.messages).toEqual([]);
  });
});

describe("通知与副作用推导", () => {
  it("noticeToMessage 的 error 形态产出可重试 tool 错误行", () => {
    expect(noticeToMessage("error", "命令失败", SID, { id: "e-1", timestamp: "T" })).toEqual({
      id: "e-1",
      role: "tool",
      content: "发生错误：命令失败",
      timestamp: "T",
      sessionId: SID,
      toolStatus: "error",
      retriable: true,
    });
  });

  it("noticeToMessage 的通用形态保留 kind 与原文", () => {
    expect(noticeToMessage("project_rule", "已注入规则", SID, { id: "n-1", timestamp: "T" })).toEqual({
      id: "n-1",
      role: "notice",
      content: "已注入规则",
      timestamp: "T",
      sessionId: SID,
      notice: { kind: "project_rule", text: "已注入规则" },
    });
  });

  it("chatEventEffects 对写文件工具置 fileChanged", () => {
    expect(
      chatEventEffects({ type: "tool_end", turn: 1, step: 1, name: "WriteFile", is_error: false, result: null }),
    ).toEqual({ fileChanged: true, refreshSessions: false, goalChanged: false });
  });

  it("chatEventEffects 对只读工具不置 fileChanged", () => {
    expect(
      chatEventEffects({ type: "tool_end", turn: 1, step: 1, name: "Read", is_error: false, result: null }),
    ).toEqual({ fileChanged: false, refreshSessions: false, goalChanged: false });
  });

  it("chatEventEffects 对出错的写工具不置 fileChanged", () => {
    expect(
      chatEventEffects({ type: "tool_end", turn: 1, step: 1, name: "WriteFile", is_error: true, result: null }),
    ).toEqual({ fileChanged: false, refreshSessions: false, goalChanged: false });
  });

  it("chatEventEffects 在 run_end 时同时刷新文件树与会话列表", () => {
    expect(
      chatEventEffects({
        type: "run_end",
        outcome: "completed",
        iterations: 1,
        usage: { input_tokens: 0, output_tokens: 0, cached_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0, cost_usd: 0 },
      }),
    ).toEqual({ fileChanged: true, refreshSessions: true, goalChanged: false });
  });

  it("chatEventEffects 对 goal_updated notice 置 goalChanged", () => {
    expect(chatEventEffects({ type: "notice", kind: "goal_updated", text: "x" })).toEqual({
      fileChanged: false,
      refreshSessions: false,
      goalChanged: true,
    });
  });

  it("chatEventEffects 对普通事件返回全 false", () => {
    expect(chatEventEffects({ type: "assistant_delta", text: "x" })).toEqual({
      fileChanged: false,
      refreshSessions: false,
      goalChanged: false,
    });
  });
});

describe("hydratePendingRequests（刷新/切会话恢复）", () => {
  it("审批/计划/目录事件全部回填为待审批", () => {
    const events: EngineEvent[] = [
      { type: "permission_required", request: { tool_name: "Bash", arguments: {}, reason: "r", tool_call_id: "c1" } },
      { type: "plan_proposed", plan: "P" },
      { type: "directory_requested", reason: "r", path: "/p", writable: true },
    ];
    const result = hydratePendingRequests(events, SID);
    expect(result.pendingApprovals).toEqual([{ event: events[0] }, { event: events[1] }, { event: events[2] }]);
    expect(result.activeQuestion).toBeNull();
    expect(result.questionMessage).toBeNull();
  });

  it("首个 question_requested 建立 activeQuestion 与同构提问行", () => {
    const result = hydratePendingRequests(
      [{ type: "question_requested", message: "选一个", schema: { a: 1 }, tool_call_id: "q-1" }],
      SID,
    );
    expect(result.activeQuestion).toEqual({ message: "选一个", schema: { a: 1 }, tool_call_id: "q-1" });
    expect(result.questionMessage).toMatchObject({
      role: "tool",
      toolName: "AskUserQuestion",
      toolCallId: "q-1",
      toolStatus: "running",
      content: "提问中…",
      question: { message: "选一个" },
      sessionId: SID,
    });
  });

  it("多个 question_requested 只取首个", () => {
    const result = hydratePendingRequests(
      [
        { type: "question_requested", message: "第一", schema: {}, tool_call_id: "q-1" },
        { type: "question_requested", message: "第二", schema: {}, tool_call_id: "q-2" },
      ],
      SID,
    );
    expect(result.activeQuestion?.message).toBe("第一");
    expect(result.questionMessage?.toolCallId).toBe("q-1");
  });

  it("空事件表返回空值（引擎重启后未决表为空）", () => {
    expect(hydratePendingRequests([], SID)).toEqual({
      pendingApprovals: [],
      activeQuestion: null,
      questionMessage: null,
    });
  });
});

describe("hydrateQueuedMessages（B-3 队列恢复）", () => {
  it("按服务端快照补建排队气泡，通道映射到 steerChannel", () => {
    const messages = hydrateQueuedMessages(
      [
        { id: "q-1", channel: "steering", text: "插话内容" },
        { id: "q-2", channel: "follow_up", text: "排队内容" },
      ],
      SID,
    );
    expect(messages).toHaveLength(2);
    expect(messages[0]).toMatchObject({
      role: "user",
      content: "插话内容",
      sessionId: SID,
      steerState: "queued",
      steerItemId: "q-1",
      steerChannel: "steer",
    });
    expect(messages[1]).toMatchObject({
      content: "排队内容",
      steerItemId: "q-2",
      steerChannel: "queue",
    });
  });

  it("空快照不产生气泡", () => {
    expect(hydrateQueuedMessages([], SID)).toEqual([]);
  });
});

