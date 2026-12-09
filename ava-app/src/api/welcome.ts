// 欢迎页个性化卡片 API（ava-server /v1/welcome）。

import { api } from "./client";
import type { WelcomeResponse } from "../types/welcome";

export const welcomeApi = {
  /** 获取欢迎数据；`refreshing: true` 表示后台生成中，可稍后重拉。 */
  get: () => api.get<WelcomeResponse>("/v1/welcome"),
  /** 强制后台重新生成（CAS，生成中返回 refreshing: false）。 */
  refresh: () => api.post<{ ok: boolean; refreshing: boolean }>("/v1/welcome/refresh"),
};
