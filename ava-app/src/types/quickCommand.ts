// 快捷指令（用户自定义斜杠指令 + 提示词模板）类型定义。
// 与后端 `ava-server::quick_commands` 的 DTO 一一对应。

/** 快捷指令实体。 */
export interface QuickCommand {
  id: string;
  /** 触发词（小写，不含 `/`），如 `translate`。 */
  name: string;
  /** 展示名，如「英译中」。 */
  title: string;
  description: string;
  /** 提示词模板，`{+}` 为参数占位。 */
  template: string;
  /** 停用后不出现在输入区候选，但配置保留。 */
  enabled: boolean;
  sort_order: number;
}

/** 创建/更新快捷指令的输入。 */
export interface QuickCommandInput {
  name: string;
  title: string;
  description: string;
  template: string;
  enabled: boolean;
  sort_order: number;
}
