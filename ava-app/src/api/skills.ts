import { api } from "./client";
import type { Skill, SkillDetail, SkillScope, SkillHubDetail, SkillHubSearchResult, SkillSquareItem } from "../types/skill";

export const skillsApi = {
  list: () => api.get<{ skills: Skill[] }>("/v1/skills"),
  get: (name: string) => api.get<SkillDetail>(`/v1/skills/${encodeURIComponent(name)}`),
  create: (body: { name: string; description: string; instructions: string; scope?: SkillScope }) =>
    api.post<{ ok: boolean; scope?: string }>("/v1/skills", body),
  update: (name: string, body: { description?: string; instructions?: string }) =>
    api.patch(`/v1/skills/${encodeURIComponent(name)}`, body),
  remove: (name: string) => api.delete<void>(`/v1/skills/${encodeURIComponent(name)}`),
  setEnabled: (name: string, enabled: boolean) =>
    api.post<void>(`/v1/skills/${encodeURIComponent(name)}/enabled`, { enabled }),
  // 技能市场（本地内置源）
  listSquare: () => api.get<{ skills: SkillSquareItem[] }>("/v1/skills/square"),
  installSquare: (name: string, scope: SkillScope) =>
    api.post<{ ok: boolean }>(`/v1/skills/square/${encodeURIComponent(name)}/install`, { scope }),
  // 从本地技能包导入（agentskills 规范打包：.zip / .skill，raw zip 字节流）
  importSkill: (file: File, scope: SkillScope) =>
    api.postRaw<{ ok: boolean; name: string; scope: SkillScope }>(
      `/v1/skills/import?scope=${encodeURIComponent(scope)}`,
      file,
      "application/zip",
    ),
  // 腾讯 SkillHub 技能市场（服务端代理上游匿名接口）
  searchHub: (q: string | null, page = 1, pageSize = 24) =>
    api.get<SkillHubSearchResult>(
      `/v1/skill-hub/skills?page=${page}&pageSize=${pageSize}` +
        (q ? `&q=${encodeURIComponent(q)}` : ""),
    ),
  hubDetail: (slug: string, namespace?: string | null) =>
    api.get<SkillHubDetail>(
      `/v1/skill-hub/skills/${encodeURIComponent(slug)}` +
        (namespace ? `?namespace=${encodeURIComponent(namespace)}` : ""),
    ),
  installHub: (slug: string, namespace: string | null | undefined, scope: SkillScope) =>
    api.post<{ ok: boolean; name: string; scope: SkillScope }>("/v1/skill-hub/install", {
      slug,
      namespace: namespace ?? null,
      scope,
    }),
};
