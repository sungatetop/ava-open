// 插件领域类型定义（对齐 ava-server plugins/model.rs）。

export interface PluginAuthor {
  name?: string;
  email?: string;
  url?: string;
}

export interface PluginComponent {
  name: string;
  path: string;
  title?: string;
  description?: string;
}

export interface PluginMcpComponent {
  name: string;
  runtimeServerName: string;
  transport: string;
  command?: string;
  args: string[];
}

export interface PluginComponents {
  skills: PluginComponent[];
  mcpServers: PluginMcpComponent[];
  agents: PluginComponent[];
  resources: PluginComponent[];
}

export interface PluginMcpRuntimeInfo {
  name: string;
  runtimeServerName: string;
  running: boolean;
  error?: string;
  toolsCount: number;
}

export interface PluginRuntimeInfo {
  state: "enabled" | "disabled" | "error";
  error?: string;
  mcpServers: PluginMcpRuntimeInfo[];
}

export interface PluginInfo {
  id: string;
  name: string;
  version: string;
  displayName?: string;
  description: string;
  icon?: string;
  author?: PluginAuthor;
  license?: string;
  homepage?: string;
  repository?: string;
  keywords: string[];
  enabled: boolean;
  scope: "global" | "workspace" | "builtin";
  components: PluginComponents;
  runtime: PluginRuntimeInfo;
}
