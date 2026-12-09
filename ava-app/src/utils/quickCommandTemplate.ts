// 快捷指令模板展开与表单校验（与后端 `ava-server::quick_commands` 口径一致）。

/** 内置斜杠命令命名空间：快捷指令不得占用（`goal-*` 前缀一并保留）。 */
export const RESERVED_QUICK_COMMAND_NAMES = ["goal", "swarm", "plan", "compact"] as const;

/** 模板参数占位符。 */
export const TEMPLATE_PLACEHOLDER = "{+}";

/** 触发词 / 展示名 / 模板长度上限（与后端常量一致）。 */
const MAX_NAME_LEN = 32;
const MAX_TITLE_LEN = 40;
const MAX_TEMPLATE_LEN = 8000;

/** 触发词归一化：去空白与前导 `/`、转小写（与后端 normalize 一致）。 */
export function normalizeQuickCommandName(raw: string): string {
  return raw.trim().replace(/^\/+/, "").toLowerCase();
}

export interface TemplateExpansion {
  /** 展开后的输入框文本（不含 `{+}`）。 */
  text: string;
  /** 光标落点偏移（相对展开文本起点）。 */
  caretOffset: number;
}

/**
 * 模板展开：含 `{+}` 时删除占位并把光标落于该处；不含占位时追加到末尾
 * （末尾已有空白则不重复补空格）。
 */
export function expandQuickCommandTemplate(template: string): TemplateExpansion {
  const idx = template.indexOf(TEMPLATE_PLACEHOLDER);
  if (idx >= 0) {
    return {
      text: template.slice(0, idx) + template.slice(idx + TEMPLATE_PLACEHOLDER.length),
      caretOffset: idx,
    };
  }
  const suffix = /\s$/.test(template) ? "" : " ";
  return { text: `${template}${suffix}`, caretOffset: template.length + suffix.length };
}

/** 表单校验结果（字段 → 中文错误文案）。 */
export interface QuickCommandFieldErrors {
  name?: string;
  title?: string;
  template?: string;
}

/**
 * 校验指令输入（与后端 `validate` 同一套规则，用于保存前即时提示）。
 * `existing` 为当前全部指令，`selfId` 为编辑场景的自身 id（重名判定排除自身）。
 */
export function validateQuickCommand(
  input: { name: string; title: string; template: string },
  existing: Array<{ id: string; name: string }>,
  selfId?: string,
): QuickCommandFieldErrors {
  const errors: QuickCommandFieldErrors = {};
  const name = normalizeQuickCommandName(input.name);

  if (!name) {
    errors.name = "触发词不能为空";
  } else if (name.length > MAX_NAME_LEN) {
    errors.name = `触发词长度不能超过 ${MAX_NAME_LEN} 个字符`;
  } else if (!/^[a-z0-9_-]+$/.test(name)) {
    errors.name = "仅允许小写字母、数字、- 与 _";
  } else if (
    (RESERVED_QUICK_COMMAND_NAMES as readonly string[]).includes(name) ||
    name.startsWith("goal-")
  ) {
    errors.name = "该触发词被内置命令占用（goal / swarm / plan / compact）";
  } else if (existing.some((c) => c.name === name && c.id !== selfId)) {
    errors.name = "该触发词已存在";
  }

  if (!input.title.trim()) {
    errors.title = "展示名不能为空";
  } else if (input.title.trim().length > MAX_TITLE_LEN) {
    errors.title = `展示名长度不能超过 ${MAX_TITLE_LEN} 个字符`;
  }

  if (!input.template.trim()) {
    errors.template = "提示词模板不能为空";
  } else if (input.template.length > MAX_TEMPLATE_LEN) {
    errors.template = `提示词模板长度不能超过 ${MAX_TEMPLATE_LEN} 个字符`;
  }

  return errors;
}
