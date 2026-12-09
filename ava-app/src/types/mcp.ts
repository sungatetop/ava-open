// MCP Server 管理领域类型定义。

export interface McpServer {
  name?: string;
  transport?: string; // "stdio" | "http"
  command?: string;
  args?: string[];
  url?: string;
  enabled?: boolean;
  include_tools?: string[];
  exclude_tools?: string[];
  headers?: Record<string, string>;
  env?: Record<string, string>;
  cwd?: string;
}

export interface McpResponse {
  servers: McpServer[];
}

export interface McpToolsResponse {
  tools: Array<{
    name: string;
    description?: string;
    input_schema?: unknown;
  }>;
}

/** 粘贴式 JSON 配置的原始形态：`{ "mcpServers": { [name]: rawConfig } }` */
export interface McpRawConfig {
  mcpServers: Record<string, unknown>;
}
