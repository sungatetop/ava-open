// 会话产物（deliverables）类型，镜像 Rust 侧交付契约（snake_case 字段）。
// 本轮交付卡片只消费 Present 显式交付坐标（对齐 dsh：文件编辑不进 tail 卡片）。

/** 一个交付文件坐标（镜像 PresentedFileRef；内容留在源文件不复制）。 */
export interface PresentedFileRef {
  /** 绝对路径（前端 openPath 打开用）。 */
  path: string;
  /** 展示路径（工作区内相对路径，posix 分隔）。 */
  display: string;
  /** 模型给用户的简短描述（可选）。 */
  description?: string;
}

/** 一轮的交付登记（内存态，live-only）：presented 坐标。
 *  历史回读不回填，由前端从 transcript 重放推导兜底（方案 A）。 */
export interface TurnDeliverables {
  /** 显式交付坐标（同路径重复宣告以最新为准）。 */
  presented: PresentedFileRef[];
}
