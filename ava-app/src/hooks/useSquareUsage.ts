// 广场用量统计拉取：仅企业登录（authority === "square"）时请求。
// 数据链路：sidecar GET /v1/square/usage?days=N（square JWT 代理）→ square my/usage。
import { useCallback, useEffect, useState } from "react";

import { apiErrorMessage } from "../api/client";
import { enterpriseApi } from "../api/enterprise";
import { useAuthStore } from "../store/authStore";
import type { SquareUsage } from "../types/enterprise";

/** 用量统计页状态：days 窗口（天）变化自动重拉；非企业登录时 active=false 且 usage 恒为 null。 */
export function useSquareUsage() {
  const authority = useAuthStore((s) => s.authority);
  const [days, setDays] = useState(30);
  const [usage, setUsage] = useState<SquareUsage | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const active = authority === "square";

  const refresh = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const resp = await enterpriseApi.usage(days);
      setUsage(resp.data);
    } catch (err) {
      setError(apiErrorMessage(err));
    } finally {
      setLoading(false);
    }
  }, [days]);

  useEffect(() => {
    if (!active) {
      setUsage(null);
      setError(null);
      setLoading(false);
      return;
    }
    void refresh();
  }, [active, refresh]);

  return { active, days, setDays, usage, loading, error, refresh };
}
