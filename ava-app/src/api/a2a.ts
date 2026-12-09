// A2A 跨实例协作 API。
// 对接 ava-server 的 /v1/a2a/* 代理端点（浏览器跨域受限，经后端代理发现/委派远程实例）。
import { api } from "./client";
import type { SquarePeer } from "../types/group";

/** 远程 A2A 实例的 AgentCard（能力发现结果）。 */
export interface AgentCard {
  name: string;
  description?: string;
  version?: string;
  a2a_endpoint_url?: string | null;
  skills?: { id: string; name: string; description?: string | null }[];
}

export interface DiscoverResult {
  card: AgentCard;
  endpoint?: string | null;
}

export interface DelegateResult {
  result?: string | null;
  state: string;
  task?: { id?: string; status?: { state?: string } } | null;
}

export const a2aApi = {
  /** 发现远程实例的 AgentCard。 */
  discover: (cardUrl: string) =>
    api.post<DiscoverResult>("/v1/a2a/discover", { card_url: cardUrl }),
  /** 委派任务到远程实例并同步等待完成。 */
  delegate: (endpoint: string, text: string, sessionId?: string) =>
    api.post<DelegateResult>("/v1/a2a/delegate", { endpoint, text, session_id: sessionId }),
  /** 拉取广场已注册实例列表（同事群建群选人等场景）。 */
  peers: (limit = 200) =>
    api.get<{ peers: SquarePeer[]; total?: number }>(`/v1/a2a/square/peers?limit=${limit}`),
};
