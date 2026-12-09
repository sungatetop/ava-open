// 团队列表数据源（列表卡片页与 Team 模式侧栏共用）。
//
// 消除 AgentTeamView / TeamSidebarPanel 两份重复的「加载 + 分页 + teamsVersion 总线」
// 实现：任一侧删除团队后调用 refresh()（内部 bump teamsVersion），另一侧订阅同一
// 版本信号自动重载，无需各自维护版本比对逻辑。

import { useCallback, useEffect, useRef, useState } from "react";
import { agentTeamsApi } from "../api/agentTeams";
import { useTeamRuntimeStore } from "../store/teamRuntimeStore";
import { useToastStore } from "../store/toastStore";
import type { AgentTeam } from "../types/agentTeam";

/** 每页数量（后端真分页）。 */
export const TEAM_PAGE_SIZE = 20;

interface UseTeamListOptions {
  /** 服务端搜索关键字（为空则不传 search）；变化时重置并重载。 */
  search?: string;
  /** 列表为空 / 刷新失败时的 toast 文案前缀。 */
  errorTitle?: string;
}

export interface UseTeamListResult {
  teams: AgentTeam[];
  total: number;
  loading: boolean;
  loadingMore: boolean;
  hasMore: boolean;
  /** 重新加载当前已加载窗口（刷新/搜索/集合变更）。 */
  refresh: () => Promise<void>;
  /** 追加下一页。 */
  loadMore: () => Promise<void>;
  /** 本地插入新建团队（创建成功即时可见，随后 refresh 校对）。 */
  prepend: (team: AgentTeam) => void;
  /** 删除团队并在成功后刷新两侧列表。 */
  remove: (team: AgentTeam) => Promise<boolean>;
}

/** 团队列表 Hook：加载、分页、集合变更同步与删除。 */
export function useTeamList({
  search = "",
  errorTitle = "加载失败",
}: UseTeamListOptions = {}): UseTeamListResult {
  const [teams, setTeams] = useState<AgentTeam[]>([]);
  const [total, setTotal] = useState(0);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const loadMoreBusyRef = useRef(false);
  // 已加载窗口：刷新/搜索后保留，避免重置回首页。
  const windowRef = useRef(0);
  const notifyTeamsChanged = useTeamRuntimeStore((s) => s.notifyTeamsChanged);
  const teamsVersion = useTeamRuntimeStore((s) => s.teamsVersion);

  const refresh = useCallback(async () => {
    setLoading(true);
    try {
      const limit = Math.max(TEAM_PAGE_SIZE, windowRef.current);
      const res = await agentTeamsApi.list(0, limit, search);
      setTeams(res.teams);
      setTotal(res.total);
      windowRef.current = res.teams.length;
    } catch (err) {
      useToastStore.getState().addToast("error", errorTitle, String(err));
    } finally {
      setLoading(false);
    }
  }, [search, errorTitle]);

  const loadMore = useCallback(async () => {
    if (loadMoreBusyRef.current) return;
    loadMoreBusyRef.current = true;
    setLoadingMore(true);
    try {
      const res = await agentTeamsApi.list(windowRef.current, TEAM_PAGE_SIZE, search);
      setTeams((prev) => [...prev, ...res.teams]);
      setTotal(res.total);
      windowRef.current += res.teams.length;
    } catch (err) {
      useToastStore.getState().addToast("error", errorTitle, String(err));
    } finally {
      loadMoreBusyRef.current = false;
      setLoadingMore(false);
    }
  }, [search, errorTitle]);

  const prepend = useCallback((team: AgentTeam) => {
    setTeams((prev) => [team, ...prev]);
    setTotal((prev) => prev + 1);
  }, []);

  const remove = useCallback(
    async (team: AgentTeam): Promise<boolean> => {
      try {
        await agentTeamsApi.remove(team.id);
        useToastStore
          .getState()
          .addToast("success", "已删除", `团队「${team.name}」已删除`);
        // 广播集合变更：本侧与另一侧列表都经同一版本信号重载，避免双份刷新逻辑。
        notifyTeamsChanged();
        return true;
      } catch (err) {
        useToastStore.getState().addToast("error", "删除失败", String(err));
        return false;
      }
    },
    [notifyTeamsChanged],
  );

  // 搜索关键字变化 / 集合变更信号 → 重载（跳过首次挂载，避免重复请求）。
  const prevKeyRef = useRef<string | null>(null);
  useEffect(() => {
    const key = `${search}|${teamsVersion}`;
    if (prevKeyRef.current === null) {
      prevKeyRef.current = key;
      void refresh();
      return;
    }
    if (prevKeyRef.current === key) return;
    prevKeyRef.current = key;
    void refresh();
  }, [search, teamsVersion, refresh]);

  return {
    teams,
    total,
    loading,
    loadingMore,
    hasMore: teams.length < total,
    refresh,
    loadMore,
    prepend,
    remove,
  };
}
