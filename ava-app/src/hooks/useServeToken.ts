// 订阅 HTML 预览镜像 token（/v1/files/serve/{token}/* 的访问门禁）。
//
// serve 端点对 Origin: null 放行（沙箱 iframe 预览），token 是唯一门禁：
// 组件渲染 iframe / <base href> 前须持有 token；未就绪时返回 null，拉取
// 完成后触发重渲染。

import { useEffect, useState } from "react";
import { currentServeToken, ensureServeToken } from "../api/files";

/** 镜像 token：未就绪为 null（调用方应回退 raw URL 或暂缓注入 base href）。 */
export function useServeToken(): string | null {
  const [token, setToken] = useState<string | null>(currentServeToken);
  useEffect(() => {
    if (currentServeToken()) return;
    let alive = true;
    ensureServeToken()
      .then((t) => {
        if (alive) setToken(t);
      })
      .catch(() => {
        /* 边车不可达等：保持 null，下次挂载重试 */
      });
    return () => {
      alive = false;
    };
  }, []);
  return token;
}
