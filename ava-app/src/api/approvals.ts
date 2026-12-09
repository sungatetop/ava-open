import { api } from "./client";
import type { ApprovalReply } from "../types/engine";

/** ProposePlan 计划审批回填载荷（走 /v1/plan/reply）。 */
export interface PlanReplyPayload {
  session_id: string;
  /** 计划文本（引擎以 plan 为键等待） */
  plan: string;
  /** 三分支裁决（对齐 onion PlanVerdict）：approve / keep_planning / dismissed */
  verdict?: "approve" | "keep_planning" | "dismissed";
  /** 批准后执行模式：interactive（逐步询问）/ auto（全权执行） */
  mode?: "interactive" | "auto";
  /** 继续规划时的用户反馈（供模型修订计划） */
  feedback?: string;
}

export const approvalApi = {
  reply: (reply: ApprovalReply) => api.post<void>("/v1/approvals/reply", reply),
  // ProposePlan 审批回填：引擎以 plan 文本为键等待（/v1/plan/reply）。
  planReply: (reply: PlanReplyPayload) => api.post<void>("/v1/plan/reply", reply),
};
