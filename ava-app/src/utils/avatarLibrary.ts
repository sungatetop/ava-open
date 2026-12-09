// 预置头像库注册表：public/avatars/library/ 下按领域 × 性别组织的静态资源
// （19 领域 × 女/男两版，男版文件名带 `_m` 后缀）。上传头像不经此表。

export interface AvatarLibraryItem {
  /** 文件名主干（女版）；男版追加 `_m` 后缀。 */
  id: string;
  /** 领域中文名。 */
  name: string;
}

export type AvatarGender = "female" | "male";

export const AVATAR_LIBRARY: AvatarLibraryItem[] = [
  { id: "avatar_assistant_general", name: "通用助理" },
  { id: "avatar_office_admin", name: "行政办公" },
  { id: "avatar_software_dev", name: "软件开发" },
  { id: "avatar_engineer", name: "工程技术" },
  { id: "avatar_data_science", name: "数据科学" },
  { id: "avatar_scientist", name: "科学研究" },
  { id: "avatar_creative_design", name: "创意设计" },
  { id: "avatar_writing_content", name: "内容创作" },
  { id: "avatar_translation", name: "翻译语言" },
  { id: "avatar_marketing", name: "市场营销" },
  { id: "avatar_ecommerce", name: "电子商务" },
  { id: "avatar_customer_service", name: "客户服务" },
  { id: "avatar_education", name: "教育培训" },
  { id: "avatar_medical", name: "医疗健康" },
  { id: "avatar_finance", name: "金融财务" },
  { id: "avatar_legal", name: "法律事务" },
  { id: "avatar_game", name: "游戏行业" },
  { id: "avatar_entrepreneur", name: "创业经营" },
  { id: "avatar_public_affairs", name: "公共事务" },
];

export const AVATAR_GENDERS: { value: AvatarGender; label: string }[] = [
  { value: "female", label: "女" },
  { value: "male", label: "男" },
];

/** 预置头像相对路径（相对 /avatars/ 前缀，即 AgentDef.avatar 存储的值）。 */
export function libraryAvatarPath(id: string, gender: AvatarGender): string {
  return `library/${id}${gender === "male" ? "_m" : ""}.png`;
}
