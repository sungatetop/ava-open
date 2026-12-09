import { api } from "./client";
import type { McpResponse, McpServer, McpToolsResponse } from "../types/mcp";

export const mcpApi = {
  list: () => api.get<McpResponse>("/v1/mcp/servers"),
  create: (body: McpServer) => api.post<{ ok: boolean; name?: string }>("/v1/mcp/servers", body),
  update: (name: string, body: Partial<McpServer>) =>
    api.patch<{ ok: boolean }>(`/v1/mcp/servers/${encodeURIComponent(name)}`, body),
  remove: (name: string) => api.delete<void>(`/v1/mcp/servers/${encodeURIComponent(name)}`),
  test: (name: string) =>
    api.post<{ ok: boolean; tool_count?: number; error?: string }>(
      `/v1/mcp/servers/${encodeURIComponent(name)}/test`,
    ),
  tools: (name: string) => api.get<McpToolsResponse>(`/v1/mcp/servers/${encodeURIComponent(name)}/tools`),
};
