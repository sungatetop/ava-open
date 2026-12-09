// 自动化任务 API（/v1/tasks*）。
import { api } from "./client";
import type { ScheduledTask, TaskInput } from "../types/task";

export const tasksApi = {
  list: () => api.get<ScheduledTask[]>("/v1/tasks"),
  create: (body: TaskInput) => api.post<{ id: string }>("/v1/tasks", body),
  update: (id: string, body: TaskInput) =>
    api.patch<{ ok: boolean }>(`/v1/tasks/${encodeURIComponent(id)}`, body),
  remove: (id: string) => api.delete<{ ok: boolean }>(`/v1/tasks/${encodeURIComponent(id)}`),
  toggle: (id: string, enabled: boolean) =>
    api.post<{ ok: boolean }>(`/v1/tasks/${encodeURIComponent(id)}/toggle`, { enabled }),
  runNow: (id: string) =>
    api.post<{ ok: boolean }>(`/v1/tasks/${encodeURIComponent(id)}/run`),
};
