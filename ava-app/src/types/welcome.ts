// 欢迎页个性化卡片类型（镜像 ava-server welcome.rs）。

/** 快捷操作卡片。 */
export interface WelcomeCard {
  title: string;
  prompt: string;
  /** 卡片归属的工作空间路径（后端按来源会话归属并做白名单校验）；缺省 = 无归属，点击沿用当前工作空间。 */
  workspace_path?: string | null;
}

/** 后端生成的欢迎数据（welcome.json 持久化结构）。 */
export interface WelcomeData {
  greeting: string;
  actions: WelcomeCard[];
  generated_at: string;
  fingerprint: string;
  recent_greetings: string[];
}

/** GET /v1/welcome 响应。 */
export interface WelcomeResponse {
  welcome: WelcomeData;
  /** cached = 后端已生成的个性化数据；default = 静态默认。 */
  source: "cached" | "default";
  /** true 表示后台正在生成，可稍后重拉。 */
  refreshing: boolean;
}
