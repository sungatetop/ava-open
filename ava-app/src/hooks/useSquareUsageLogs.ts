// 逐条用量明细分页状态（square my/usage/logs，经 sidecar 透传）。
// 仅广场（企业）账号启用；窗口切换时回到第一页。
import { useCallback, useEffect, useState } from "react";

import { apiErrorMessage } from "../api/client";
import { enterpriseApi } from "../api/enterprise";
import { useAuthStore } from "../store/authStore";
import type { SquareUsageLog } from "../types/enterprise";

/** 明细时间窗（天）：0 = 仅今天。 */
export type UsageLogsWindow = 0 | 7 | 30;

const PAGE_SIZE = 20;

/** 用量明细表数据源：{ window, setWindow, logs, total, page, loading, error, refresh }。 */
export function useSquareUsageLogs() {
  const authority = useAuthStore((s) => s.authority);
  const active = authority === "square";
  const [window, setWindow] = useState<UsageLogsWindow>(30);
  const [page, setPage] = useState(1);
  const [logs, setLogs] = useState<SquareUsageLog[]>([]);
  const [total, setTotal] = useState(0);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [tick, setTick] = useState(0);

  useEffect(() => {
    if (!active) {
      setLogs([]);
      setTotal(0);
      return;
    }
    let cancelled = false;
    setLoading(true);
    setError(null);
    enterpriseApi
      .usageLogs(window, page, PAGE_SIZE)
      .then((res) => {
        if (cancelled) return;
        setLogs(res.data.logs ?? []);
        setTotal(res.data.total ?? 0);
      })
      .catch((e: unknown) => {
        if (cancelled) return;
        setLogs([]);
        setTotal(0);
        setError(apiErrorMessage(e));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [active, window, page, tick]);

  const refresh = useCallback(() => setTick((t) => t + 1), []);
  const selectWindow = useCallback((w: UsageLogsWindow) => {
    setWindow(w);
    setPage(1);
  }, []);

  const totalPages = Math.max(1, Math.ceil(total / PAGE_SIZE));

  return {
    active,
    window,
    setWindow: selectWindow,
    page,
    setPage,
    totalPages,
    logs,
    total,
    loading,
    error,
    refresh,
  };
}
