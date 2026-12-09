// 广场积分余额拉取：仅企业登录（authority === "square"）时请求。
// 数据链路：sidecar GET /v1/square/credits（square JWT 代理）→ square my/credits。
import { useCallback, useEffect, useState } from "react";

import { apiErrorMessage } from "../api/client";
import { enterpriseApi } from "../api/enterprise";
import { useAuthStore } from "../store/authStore";
import type { SquareCredits } from "../types/enterprise";

/** 个人中心广场积分卡片状态：非企业登录时 active=false 且 credits 恒为 null。 */
export function useSquareCredits() {
  const authority = useAuthStore((s) => s.authority);
  const [credits, setCredits] = useState<SquareCredits | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const active = authority === "square";

  const refresh = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const resp = await enterpriseApi.credits();
      setCredits(resp.data);
    } catch (err) {
      setError(apiErrorMessage(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (!active) {
      setCredits(null);
      setError(null);
      setLoading(false);
      return;
    }
    void refresh();
  }, [active, refresh]);

  return { active, credits, loading, error, refresh };
}
