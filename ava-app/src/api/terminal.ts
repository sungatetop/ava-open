// 终端（Terminal）API。
// 对接 ava-server 的 /v1/terminal/* 端点，供 Canvas 终端标签使用。
// 后端为 PTY 会话：input 为原始键盘流（xterm onData），output 为原始 ANSI 字节流。

import { api } from "./client";

/** 终端会话元信息。 */
export interface TerminalInfo {
  id: string;
  cwd: string;
  running: boolean;
}

/** POST /v1/terminal/create 响应。 */
export interface TerminalCreateResponse {
  ok: boolean;
  id: string;
}

/** GET /v1/terminal/read 响应。 */
export interface TerminalReadResponse {
  id: string;
  output: string;
  status: "running" | "exited";
  exit_code: number | null;
}

export const terminalApi = {
  /** 列出所有终端会话。 */
  list: () => api.get<{ sessions: TerminalInfo[] }>("/v1/terminal/list"),

  /** 创建工作目录下的新终端。 */
  create: (cwd = "") => api.post<TerminalCreateResponse>("/v1/terminal/create", { cwd }),

  /** 向会话写入原始键盘流（不追加换行，回车由调用方发送 \r）。 */
  write: (id: string, input: string) => api.post<{ ok: boolean }>("/v1/terminal/write", { id, input }),

  /** 读取并清空会话输出（原始 ANSI 序列 + 运行状态）。 */
  read: (id: string) => api.get<TerminalReadResponse>(`/v1/terminal/read?id=${encodeURIComponent(id)}`),

  /** 调整会话终端尺寸（前端容器变化时同步给 PTY）。 */
  resize: (id: string, cols: number, rows: number) =>
    api.post<{ ok: boolean }>("/v1/terminal/resize", { id, cols, rows }),

  /** 关闭会话。 */
  close: (id: string) => api.post<{ ok: boolean }>("/v1/terminal/close", { id }),
};
