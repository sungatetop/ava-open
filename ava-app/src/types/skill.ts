// 技能领域类型定义（对齐 ava-server skills.rs 返回结构）。

// 技能作用域：全局（用户级）/ 项目（工作区）
export type SkillScope = "global" | "project";

// 技能目录条目作用域：插件提供的技能为 "plugin"（随插件启停联动）。
export type SkillEntryScope = SkillScope | "plugin";

// 技能目录条目（列表返回）
export interface Skill {
  name: string;
  description: string;
  enabled: boolean;
  scope: SkillEntryScope;
  /** 产物来源（"skill-learning" = 自动学习生成）。 */
  origin?: string | null;
}

// 技能详情（含完整指令，供编辑/详情渲染）
export interface SkillDetail extends Skill {
  instructions: string;
}

// 技能广场条目（字段命名对齐 SkillHub skill 对象，见
// docs/ava-app/references/skillhub-api-research.md）。
// 本地源：source="local"、namespace=null，远端接入（community/enterprise）时
// 同一模型承载 @ns/slug 坐标与 labels/stats 等扩展字段。
export interface SkillSquareItem {
  /** 稳定安装键（= 目录名；远端为 SkillHub slug）。 */
  slug: string;
  /** 兼容保留 = slug（本地安装/去重寻址键）。 */
  name: string;
  /** 展示名（frontmatter name，可中文；缺省回退 slug）。 */
  displayName: string;
  /** 一句话简介（description 首行）。 */
  summary: string;
  description: string;
  version: string;
  author: string;
  category?: string | null;
  iconUrl?: string | null;
  license?: string | null;
  /** 条目来源："local" 本地源；远端为 "community" | "enterprise"。 */
  source: string;
  /** 远端命名空间坐标（@ns/slug），本地源为 null。 */
  namespace: { canonicalName: string; handle: string; publicSlug: string } | null;
  /** SKILL.md 修改时间（Unix 毫秒；远端为版本更新时间）。 */
  updatedAt: number;
  installed: boolean;
  enabled?: boolean;
  /** 远端扩展（SkillHub stats/labels），本地源缺省。 */
  stats?: { downloads: number; stars: number; installs: number };
  labels?: Record<string, string>;
  /** 远端发布者认证（SkillHub publisher.verified），本地源缺省。 */
  verified?: boolean;
}

// 腾讯 SkillHub 技能详情（服务端 /v1/skill-hub/skills/{slug} 归一化返回，
// 上游契约见 docs/ava-app/references/skillhub-api-research.md）。
export interface SkillHubSecurityReport {
  status?: string;
  statusText?: string;
  reportUrl?: string;
}

export interface SkillHubDetail {
  slug: string;
  displayName: string;
  summary: string;
  /** 上游概述 markdown（多为空，空时仅展示 summary）。 */
  overviewMd?: string;
  category?: string | null;
  iconUrl?: string | null;
  /** 最新版本号（上游 latestVersion.version）。 */
  version: string;
  changelog?: unknown;
  /** community | enterprise。 */
  source: string;
  namespace: { canonicalName: string | null; handle: string | null; publicSlug: string | null } | null;
  owner: string;
  publisherName?: string | null;
  verified: boolean;
  downloads: number;
  stars: number;
  installs: number;
  labels?: Record<string, string> | null;
  /** 安全报告（科恩 keen / 腾讯云鼎 sanbu 静态分析），缺省无报告。 */
  securityReports: { keen?: SkillHubSecurityReport | null; sanbu?: SkillHubSecurityReport | null } | null;
  updatedAt: number;
  hubUrl: string;
}

// SkillHub 搜索响应（服务端 /v1/skill-hub/skills，条目结构 = SkillSquareItem 远端形态）。
export interface SkillHubSearchResult {
  skills: SkillSquareItem[];
  total: number;
  page: number;
  pageSize: number;
}
