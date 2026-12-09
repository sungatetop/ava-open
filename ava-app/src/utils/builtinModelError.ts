/**
 * 内置模型（square 网关 D7）错误文案映射（方案 §4.4 F4）。
 *
 * D7 信封是 OpenAI 错误形状 `{"error":{"message","code","type"}}`（ava-server
 * square_gw.rs `d7_envelope`），但错误到达前端的形态有三类：
 * 1. `sendMessage` catch：client.ts 抛出的 Error（message = 信封 detail 或 HTTP
 *    友好文案，附加 `status` / `code` 字段）；
 * 2. `run_end` model_error 的 `errors[]`：provider 错误 Display 文本
 *    `provider 返回错误 (HTTP 401): <D7 message>`——`code` 不在其中，message 文案在；
 * 3. 原始 JSON 信封文本（body 原文出现在错误串中时）。
 *
 * 因此按「code 关键字 → D7 message 文案子串」双级匹配，均未命中返回 null
 * （调用方走既有通用错误路径，零回归）。
 */

export interface FriendlyBuiltinModelError {
  title: string;
  detail?: string;
}

/** D7 三类错误：code / message 文案与 ava-server `d7_envelope` 保持同源。 */
const D7_MATCHERS: Array<{
  code: string;
  /** D7 message 文案子串（provider Display 路径按文案匹配的依据）。 */
  message: string;
  title: string;
  detail?: string;
}> = [
  {
    code: "square_token_expired",
    message: "square 登录已过期",
    title: "square 登录已过期",
    detail: "请重新登录企业账号后再使用内置模型。",
  },
  {
    code: "builtin_quota_exhausted",
    message: "内置模型额度已用尽",
    title: "内置模型额度已用尽",
    detail: "请联系企业管理员，或临时切换本地 / 自定义模型。",
  },
  {
    code: "builtin_unavailable",
    message: "内置模型服务暂不可用",
    title: "内置模型服务暂不可用",
    detail: "请稍后重试或切换本地模型。",
  },
];

/** 从错误对象提取可匹配文本：字符串原样；Error 拼 code 字段与 message；数组逐项拼接；其余 JSON 序列化兜底。 */
function errorTextOf(err: unknown): string {
  if (typeof err === "string") return err;
  if (Array.isArray(err)) return err.map((x) => String(x)).join("\n");
  if (err instanceof Error) {
    const code = (err as Error & { code?: string }).code;
    return `${code ?? ""}\n${err.message}`;
  }
  try {
    const serialized = JSON.stringify(err);
    if (serialized) return serialized;
  } catch {
    /* fallthrough */
  }
  return String(err);
}

/**
 * 内置模型错误 → 友好文案：命中 D7 三类（code 或 message 文案）时返回
 * toast 用 title/detail；未命中返回 null（调用方走既有通用错误路径）。
 */
export function friendlyBuiltinModelError(err: unknown): FriendlyBuiltinModelError | null {
  const text = errorTextOf(err);
  if (!text) return null;
  for (const m of D7_MATCHERS) {
    if (text.includes(m.code) || text.includes(m.message)) {
      return { title: m.title, detail: m.detail };
    }
  }
  return null;
}
