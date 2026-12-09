// 节点内嵌编辑器数据源：智能体 / 模型 / MCP 服务 / 技能列表。
// 智能体 / MCP / 技能走模块级 Promise 缓存（画布上多节点共享一次请求）；
// 模型改订阅 catalog store 单源（不再自拉 GET /v1/models，也不再用展示名拼 id）。

import { useEffect, useMemo, useState } from "react";
import { agentsApi } from "../../../api/agents";
import { mcpApi } from "../../../api/mcp";
import { skillsApi } from "../../../api/skills";
import { useModelCatalogStore } from "../../../store/modelCatalogStore";
import type { AgentDef } from "../../../types/agent";
import type { ModelOption } from "../../../types/models";

let agentsPromise: Promise<AgentDef[]> | null = null;
let mcpPromise: Promise<string[]> | null = null;
let skillsPromise: Promise<string[]> | null = null;

function loadAgents(): Promise<AgentDef[]> {
  agentsPromise ??= agentsApi
    .list()
    .then((list) => list ?? [])
    .catch(() => []);
  return agentsPromise;
}

function loadMcpServers(): Promise<string[]> {
  mcpPromise ??= mcpApi
    .list()
    .then((res) =>
      (res.servers ?? [])
        .map((s) => s.name)
        .filter((n): n is string => typeof n === "string" && n.length > 0),
    )
    .catch(() => []);
  return mcpPromise;
}

function loadSkills(): Promise<string[]> {
  skillsPromise ??= skillsApi
    .list()
    .then((res) => (res.skills ?? []).map((s) => s.name))
    .catch(() => []);
  return skillsPromise;
}

/** 按需加载智能体/模型/MCP/技能选项（need* 传 false 不请求）。 */
export function useNodeOptions(
  needAgents: boolean,
  needModels: boolean,
  needMcp = false,
  needSkills = false,
) {
  const [agents, setAgents] = useState<AgentDef[]>([]);
  const [mcpServers, setMcpServers] = useState<string[]>([]);
  const [skills, setSkills] = useState<string[]>([]);
  const catalogModels = useModelCatalogStore((s) => s.models);
  const ensureCatalog = useModelCatalogStore((s) => s.ensured);

  useEffect(() => {
    let cancelled = false;
    if (needAgents) void loadAgents().then((l) => !cancelled && setAgents(l));
    if (needModels) void ensureCatalog();
    if (needMcp) void loadMcpServers().then((l) => !cancelled && setMcpServers(l));
    if (needSkills) void loadSkills().then((l) => !cancelled && setSkills(l));
    return () => {
      cancelled = true;
    };
  }, [needAgents, needModels, needMcp, needSkills, ensureCatalog]);

  // 平铺模型记录 → 节点下拉选项（id 用 <provider>:<model_id>，可路由；修 P13 展示名拼接）。
  const models = useMemo<ModelOption[]>(
    () =>
      needModels
        ? catalogModels.map((m) => ({ id: m.id, displayName: m.displayName, provider: m.providerName }))
        : [],
    [needModels, catalogModels],
  );

  return { agents, models, mcpServers, skills };
}
