// 用户预置头像库 —— 选型来源 assets/ava-logo-samples/avatars（职业角色 chibi）。
// 资源落在 public/avatars/user，按 Vite 静态服务根路径引用；
// 自定义上传头像经 /v1/agents/avatars 落盘，avatar 字段存返回的相对 URL。

export interface UserAvatarLibraryItem {
  /** 文件名（public/avatars/user/ 下）。 */
  file: string;
  /** 职业角色中文名。 */
  name: string;
}

export const USER_AVATAR_LIBRARY: UserAvatarLibraryItem[] = [
  { file: "a01_developer.png", name: "开发者" },
  { file: "a02_designer.png", name: "设计师" },
  { file: "a03_data_analyst.png", name: "数据分析师" },
  { file: "a04_doctor.png", name: "医生" },
  { file: "a05_teacher.png", name: "教师" },
  { file: "a06_lawyer.png", name: "律师" },
  { file: "a07_finance.png", name: "财务" },
  { file: "a08_marketing.png", name: "市场" },
  { file: "a09_researcher.png", name: "研究员" },
  { file: "a10_support.png", name: "客服" },
  { file: "a11_creator.png", name: "创作者" },
  { file: "a12_devops.png", name: "运维" },
  { file: "a13_product_manager.png", name: "产品经理" },
  { file: "a14_student.png", name: "学生" },
];

/** 预置头像完整路径（即 user.avatar 存储值）。 */
export function userPresetAvatarUrl(file: string): string {
  return `/avatars/user/${file}`;
}

/** 头像值是否为图片（预置 / 上传的相对 URL 均以 / 开头；否则为字符头像）。 */
export function isImageAvatar(avatar?: string | null): boolean {
  return !!avatar && avatar.startsWith("/");
}
