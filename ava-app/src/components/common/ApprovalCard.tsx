import { useState } from "react";
import { ShieldAlert, ClipboardList, FolderOpen, Check, X } from "lucide-react";
import { EngineEvent, ApprovalDecision, ApprovalReply } from "../../types/engine";
import { useChatStore } from "../../store/chatStore";
import { Tooltip } from "./Tooltip";

interface ApprovalCardProps {
  event: EngineEvent;
  /** 审批提交回调（默认走全局 chatStore；画布内嵌聊天按会话传入） */
  onSubmit?: (reply: ApprovalReply) => Promise<void>;
  /** 回填审批的会话 id（默认取全局 currentSessionId；画布内嵌聊天按绑定会话传入） */
  sessionId?: string;
}

/** 判定层机器 reason → 人话（走查 C-3）：后端 reason 是英文机器码
 *  （"manual approval required" 等），原样展示会造成审批卡中英混杂。
 *  已知码映射为中文；未知的原样展示（子代理/A2A/转人工审核意见是人类可读文本）。 */
const REASON_LABELS: Record<string, string> = {
  "manual approval required": "该操作需要你的批准",
  "critical approval required": "高危操作，需要你的批准",
};

function ApprovalCardInner({ event, onSubmit, sessionId }: ApprovalCardProps) {
  const storeCurrentSessionId = useChatStore((s) => s.currentSessionId);
  const storeSubmitApproval = useChatStore((s) => s.submitApproval);
  const currentSessionId = sessionId ?? storeCurrentSessionId;
  const submitApproval = onSubmit ?? storeSubmitApproval;
  const [submitting, setSubmitting] = useState(false);
  // 计划拒绝态：true 时展示反馈输入框（对齐 openworker PlanCard 的 Request changes）。
  const [rejecting, setRejecting] = useState(false);
  const [feedback, setFeedback] = useState("");

  const doReply = async (payload: { decision?: ApprovalDecision; answer?: string; granted?: boolean; plan?: string; mode?: "interactive" | "auto"; feedback?: string; verdict?: "approve" | "keep_planning" | "dismissed" }) => {
    if (!currentSessionId) return;
    setSubmitting(true);
    const tool_call_id =
      event.type === "permission_required" ? event.request.tool_call_id ?? undefined : undefined;
    await submitApproval({
      session_id: currentSessionId,
      decision: payload.decision as ApprovalDecision,
      tool_call_id,
      answer: payload.answer,
      granted: payload.granted,
      plan: payload.plan,
      mode: payload.mode,
      feedback: payload.feedback,
      verdict: payload.verdict,
    });
    setSubmitting(false);
  };

  if (event.type === "permission_required") {
    const { request } = event;
    // M9 来源徽标：子代理审批桥的请求带 `subagent:{agent_id}`，提示授权作用于子 run。
    const subagentId = request.source_agent_id?.startsWith("subagent:")
      ? request.source_agent_id.slice("subagent:".length)
      : null;
    // A2A 来源徽标（阶段 6 收尾）：A2A 调用方轮次的审批请求带 `name(instance_id)`
    // 身份摘要，提示授权作用于远端实例驱动的运行。
    const a2aSource = !subagentId && request.source_agent_id ? request.source_agent_id : null;
    return (
      <div className="rounded-md border border-[var(--color-warning-muted)] bg-[var(--color-warning-subtle)] p-4">
        <div className="flex items-center gap-2 mb-2">
          <ShieldAlert size={16} className="text-[var(--color-warning)]" />
          <span className="text-13 font-semibold text-[var(--color-text-primary)]">需要授权</span>
          {subagentId && (
            <Tooltip content={`来自子智能体 ${subagentId} 的工具调用`} variant="multiline" side="top">
              <span
                className="px-1.5 py-0.5 text-11 font-semibold rounded-sm bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
              >
                子智能体
              </span>
            </Tooltip>
          )}
          {a2aSource && (
            <Tooltip content={`来自 A2A 实例 ${a2aSource} 的工具调用`} variant="multiline" side="top">
              <span
                className="px-1.5 py-0.5 text-11 font-semibold rounded-sm bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
              >
                来自实例 {a2aSource}
              </span>
            </Tooltip>
          )}
        </div>
        {request.reason && (
          <div className="text-13 text-[var(--color-text-secondary)] mb-3 break-words">
            {REASON_LABELS[request.reason] ?? request.reason}
          </div>
        )}
        {request.arguments && Object.keys(request.arguments).length > 0 && (
          <pre className="mb-3 max-h-40 overflow-auto rounded-sm bg-[var(--color-bg-input)] p-2 text-12 text-[var(--color-text-secondary)]">
            {JSON.stringify(request.arguments, null, 2)}
          </pre>
        )}
        <div className="flex flex-wrap gap-2">
          {/* 主按钮「仅允许本次」（走查 C-3）：原「允许一次」易被读成「一次之后
              还要再确认」；「仅」明确作用域只到本次调用。 */}
          <button disabled={submitting} onClick={() => doReply({ decision: "once" })} className="px-3 py-1.5 text-12 font-semibold rounded-sm bg-[var(--color-accent)] text-[var(--color-text-on-accent)] hover:bg-[var(--color-accent-hover)] disabled:opacity-50">
            仅允许本次
          </button>
          <button disabled={submitting} onClick={() => doReply({ decision: "always_tool" })} className="px-3 py-1.5 text-12 font-semibold rounded-sm border border-[var(--color-border-default)] text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)] disabled:opacity-50">
            始终允许该工具
          </button>
          {/* 每应用授权（ADR-003 D8）：仅语义通道操作带 app_id 时提供，限定为「该应用」而非「该工具」。 */}
          {typeof request.arguments?.app_id === "string" && (
            <button disabled={submitting} onClick={() => doReply({ decision: "always_app" })} className="px-3 py-1.5 text-12 font-semibold rounded-sm border border-[var(--color-border-default)] text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)] disabled:opacity-50">
              总是允许此应用
            </button>
          )}
          <button disabled={submitting} onClick={() => doReply({ decision: "deny" })} className="px-3 py-1.5 text-12 font-semibold rounded-sm border border-[var(--color-error-muted)] text-[var(--color-error)] hover:bg-[var(--color-error-subtle)] disabled:opacity-50">
            拒绝
          </button>
        </div>
      </div>
    );
  }

  if (event.type === "plan_proposed") {
    return (
      <div className="rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] p-4">
        <div className="flex items-center gap-2 mb-2">
          <ClipboardList size={16} className="text-[var(--color-accent)]" />
          <span className="text-13 font-semibold text-[var(--color-text-primary)]">计划方案</span>
        </div>
        <pre className="mb-3 whitespace-pre-wrap rounded-sm bg-[var(--color-bg-input)] p-3 text-13 text-[var(--color-text-secondary)]">
          {event.plan}
        </pre>
        {rejecting ? (
          <div className="flex flex-wrap items-center gap-2">
            <input
              className="min-w-[200px] flex-1 field-sm px-2 py-1.5 text-12 text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
              placeholder="计划需要怎么改？"
              value={feedback}
              autoFocus
              onChange={(e) => setFeedback(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && feedback.trim()) {
                  doReply({ verdict: "keep_planning", plan: event.plan, feedback: feedback.trim() });
                }
              }}
            />
            <button disabled={submitting} onClick={() => setRejecting(false)} className="px-3 py-1.5 text-12 font-semibold rounded-sm border border-[var(--color-border-default)] text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)] disabled:opacity-50">
              返回
            </button>
            <button disabled={submitting || !feedback.trim()} onClick={() => doReply({ verdict: "keep_planning", plan: event.plan, feedback: feedback.trim() })} className="flex items-center gap-1 px-3 py-1.5 text-12 font-semibold rounded-sm border border-[var(--color-error-muted)] text-[var(--color-error)] hover:bg-[var(--color-error-subtle)] disabled:opacity-50">
              <X size={13} /> 发送反馈
            </button>
          </div>
        ) : (
          <div className="flex flex-wrap gap-2">
            <button disabled={submitting} onClick={() => doReply({ verdict: "approve", plan: event.plan, mode: "interactive" })} className="px-3 py-1.5 text-12 font-semibold rounded-sm border border-[var(--color-border-default)] text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)] disabled:opacity-50">
              同意，逐步询问
            </button>
            <button disabled={submitting} onClick={() => doReply({ verdict: "approve", plan: event.plan, mode: "auto" })} className="flex items-center gap-1 px-3 py-1.5 text-12 font-semibold rounded-sm bg-[var(--color-accent)] text-[var(--color-text-on-accent)] hover:bg-[var(--color-accent-hover)] disabled:opacity-50">
              <Check size={13} /> 同意并执行
            </button>
            <button disabled={submitting} onClick={() => setRejecting(true)} className="flex items-center gap-1 px-3 py-1.5 text-12 font-semibold rounded-sm border border-[var(--color-error-muted)] text-[var(--color-error)] hover:bg-[var(--color-error-subtle)] disabled:opacity-50">
              <X size={13} /> 请求修改
            </button>
          </div>
        )}
      </div>
    );
  }

  if (event.type === "directory_requested") {
    return (
      <div className="rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] p-4">
        <div className="flex items-center gap-2 mb-2">
          <FolderOpen size={16} className="text-[var(--color-accent)]" />
          <span className="text-13 font-semibold text-[var(--color-text-primary)]">目录授权</span>
        </div>
        <div className="text-13 text-[var(--color-text-secondary)] mb-1">
          请求访问：<span className="font-mono font-semibold text-[var(--color-text-primary)]">{event.path}</span>
          {event.writable && <span className="ml-1 text-[var(--color-warning)]">（可写）</span>}
        </div>
        {event.reason && <div className="text-12 text-[var(--color-text-tertiary)] mb-3">{event.reason}</div>}
        <div className="flex gap-2">
          <button disabled={submitting} onClick={() => doReply({ granted: true })} className="px-3 py-1.5 text-12 font-semibold rounded-sm bg-[var(--color-accent)] text-[var(--color-text-on-accent)] hover:bg-[var(--color-accent-hover)] disabled:opacity-50">
            授予
          </button>
          <button disabled={submitting} onClick={() => doReply({ granted: false })} className="px-3 py-1.5 text-12 font-semibold rounded-sm border border-[var(--color-error-muted)] text-[var(--color-error)] hover:bg-[var(--color-error-subtle)] disabled:opacity-50">
            拒绝
          </button>
        </div>
      </div>
    );
  }

  return null;
}

export function ApprovalCard(props: ApprovalCardProps) {
  return <ApprovalCardInner key={JSON.stringify(props.event)} {...props} />;
}
