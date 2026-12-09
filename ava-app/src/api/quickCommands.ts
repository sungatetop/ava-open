import { api } from "./client";
import type { QuickCommand, QuickCommandInput } from "../types/quickCommand";

/** 快捷指令 CRUD（端点见 ava-server `routes/quick_commands.rs`）。 */
export const quickCommandsApi = {
  list: () => api.get<QuickCommand[]>("/v1/quick-commands"),
  create: (input: QuickCommandInput) => api.post<QuickCommand>("/v1/quick-commands", input),
  update: (id: string, input: QuickCommandInput) =>
    api.patch<QuickCommand>(`/v1/quick-commands/${encodeURIComponent(id)}`, input),
  remove: (id: string) =>
    api.delete<{ ok: boolean }>(`/v1/quick-commands/${encodeURIComponent(id)}`),
};
