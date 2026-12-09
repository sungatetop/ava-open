// Computer Use（屏幕控制）API。
// 对接 ava-server 的 /v1/computer-use/settings 端点（开关读写）。

import { api } from "./client";

/** Computer Use 开关状态。 */
export interface ComputerUseSettings {
  enabled: boolean;
}

export const computerUseApi = {
  /** 读取 Computer Use 开关状态。 */
  get: () => api.get<ComputerUseSettings>("/v1/computer-use/settings"),
  /** 写入 Computer Use 开关状态。 */
  update: (enabled: boolean) =>
    api.put<ComputerUseSettings>("/v1/computer-use/settings", { enabled }),
};
