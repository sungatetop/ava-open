import { api } from "./client";

/** skill-learning 学习领域（对齐 ava-skill-learning 存储结构）。 */
export type InstinctStatus = "Pending" | "Active" | "Stale" | "Superseded" | "Retired" | "Archived" | "ConflictHold";

export interface Instinct {
  id: string;
  trigger: string;
  action: string;
  confidence: number;
  domain: string;
  source: string;
  scope: "Project" | "Global";
  project_id?: string | null;
  project_name?: string | null;
  evidence: string[];
  evidence_outcome?: string | null;
  created_at: string;
  updated_at: string;
  status: InstinctStatus;
}

export interface InstinctEntry {
  /** 归属项目（"global" = 全局晋升产物）。 */
  project_id: string;
  instinct: Instinct;
  observation_ids?: string[] | null;
}

export interface Observation {
  id: string;
  timestamp: string;
  event: "user_message" | "assistant_message" | "tool_start" | "tool_complete";
  session_id: string;
  project_id: string;
  project_name?: string;
  cwd?: string;
  tool_name?: string;
  tool_input?: string;
  tool_output?: string;
  message_text?: string;
  outcome?: "success" | "failure" | "interrupted";
  turn?: number;
}

export interface ProjectStats {
  project_id: string;
  project_name?: string | null;
  cwd?: string | null;
  observations: number;
  instincts: number;
  active_instincts: number;
}

export interface SkillLearningStatus {
  enabled: boolean;
  backend: "heuristic" | "llm";
  storage_root: string;
  projects: ProjectStats[];
}

export const skillLearningApi = {
  /** 状态与项目统计。 */
  status: () => api.get<SkillLearningStatus>("/v1/skill-learning/status"),

  /** 观察记录（新→旧）。 */
  observations: (projectId = "all", limit = 50) =>
    api.get<{ observations: Observation[] }>(
      `/v1/skill-learning/observations?project_id=${encodeURIComponent(projectId)}&limit=${limit}`
    ),

  /** instinct 列表。 */
  instincts: (projectId = "all") =>
    api.get<{ instincts: InstinctEntry[] }>(
      `/v1/skill-learning/instincts?project_id=${encodeURIComponent(projectId)}`
    ),

  /** 手动触发 调度（分析 + upsert + 进化生成）。 */
  evolve: (projectId?: string) =>
    api.post<{ ok: boolean; projects_processed: number }>("/v1/skill-learning/evolve", {
      project_id: projectId,
    }),

  /** 衰减 + 清理低置信非活跃 instinct。 */
  prune: (projectId?: string) =>
    api.post<{ ok: boolean; decayed: number; removed: number }>("/v1/skill-learning/prune", {
      project_id: projectId,
    }),

  /** 跨项目晋升（≥2 项目、avg ≥0.8 → global）。 */
  promote: () =>
    api.post<{ ok: boolean; promoted: Instinct[] }>("/v1/skill-learning/promote", {}),
};
