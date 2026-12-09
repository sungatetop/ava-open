/**
 * 引擎错误文案人话化：把后端/供应商直出的技术错误串（`HTTP 请求失败: error sending
 * request for url (…)`、`ERR fetch failed`、`HTTP 404 Not Found: {...}` 等）归类为
 * 一句可读主因 + 可选处置建议；原始串保留在 `detail`，由 UI 折叠进「技术详情」，
 * 排障信息不丢失。
 *
 * 纯函数、无副作用，供错误回复气泡与需要同款映射的调用点复用。
 */
export interface EngineErrorText {
  /** 气泡正文主因（一句人话） */
  summary: string;
  /** 处置建议（缺省表示无需额外指引） */
  hint?: string;
  /** 原始错误串（已剥离「发生错误：」前缀与首尾空白；空串表示后端未给原因） */
  detail: string;
  /** 恢复动作：continue = 上下文超限类（操作行渲染「继续」按钮，发送"继续"接续本轮）；
   *  retry = 其余错误（缺省，操作行渲染「重试」按钮）。 */
  recoverable: "retry" | "continue";
}

interface ErrorRule {
  pattern: RegExp;
  summary: string;
  hint?: string;
  /** 命中该规则的恢复动作（缺省 retry）。 */
  recoverable?: "retry" | "continue";
}

/** 匹配顺序即优先级：先具体后泛化（模型不可用 → 鉴权 → 权限 → 限流 → 超时 → 5xx → 网络 → 上下文）。 */
const RULES: ErrorRule[] = [
  {
    pattern: /找不到模型|模型已禁用|model not found|does not exist|no such model|unknown model/i,
    summary: "所选模型不可用",
    hint: "该模型可能已下线或被禁用，请在设置中更换模型后重试。",
  },
  {
    // UX 报告缺陷⑧：模型未开通场景（`HTTP 404 Not Found: {"error":...}`）此前
    // 无专属规则，落入兜底后真正原因只存在于折叠的「技术详情」中，主因不可见。
    // 置于「找不到模型」之后：后者对 `model not found` 等更具体形态优先命中。
    pattern: /\b404\b|not found|not exist|不存在|未开通/i,
    summary: "请求的模型不存在或未开通",
    hint: "请确认模型名称正确且当前账号已开通该模型；也可到 设置 → 模型引擎 更换模型后重试。",
  },
  {
    pattern: /\b401\b|unauthorized|invalid api key|无效的?密钥|鉴权失败|authentication/i,
    summary: "模型服务鉴权失败",
    hint: "请检查供应商的 API Key 是否填写正确、是否已过期。",
  },
  {
    pattern: /\b403\b|forbidden|无权限|permission denied/i,
    summary: "没有访问该模型的权限",
    hint: "请确认当前 API Key / 账号已开通该模型。",
  },
  {
    pattern: /\b429\b|rate.?limit|too many requests|限流|请求过于频繁/i,
    summary: "请求过于频繁，已被供应商限流",
    hint: "稍等片刻后重试，或降低并发请求。",
  },
  {
    pattern: /空闲超时|idle.?timeout|stream.?timeout|timed out|超时/i,
    summary: "模型长时间没有响应，已超时",
    hint: "可直接重试；若反复出现，建议换用响应更快的模型。",
  },
  {
    pattern: /HTTP\s*5\d\d|internal server error|bad gateway|service unavailable|网关错误/i,
    summary: "模型服务端出错",
    hint: "通常是供应商侧的临时故障，稍后重试即可。",
  },
  {
    pattern: /发送请求失败|error sending request|fetch failed|连接失败|ECONNREFUSED|ECONNRESET|ENOTFOUND|network error/i,
    summary: "无法连接到模型服务",
    hint: "请检查网络连通性，以及供应商 Base URL 是否可访问。",
  },
  {
    // 上下文超限（含引擎自愈压缩后仍未收敛）：重试无法缓解（同样的上下文再次超限），
    // 恢复动作是「继续」——引擎收到后自动压缩历史并接续本轮任务，操作行渲染继续按钮。
    pattern: /maximum context|context.{0,12}(length|window)|上下文.{0,8}(超|上限|过长)|自愈未收敛|too many tokens/i,
    summary: "上下文长度超出模型上限",
    hint: "点击操作行的「继续」按钮，引擎会自动压缩历史后接续本轮任务。",
    recoverable: "continue",
  },
];

/** 前端落库前缀（noticeToMessage 拼在错误正文前），展示前剥离，避免与主因重复。 */
const ERROR_PREFIX = /^发生错误[:：]\s*/;

export function humanizeEngineError(raw: string): EngineErrorText {
  const detail = raw.replace(ERROR_PREFIX, "").trim();
  if (!detail) {
    return { summary: "本轮响应失败", hint: "后端未返回具体原因，可点击重试。", detail: "", recoverable: "retry" };
  }
  for (const rule of RULES) {
    if (rule.pattern.test(detail)) {
      return { summary: rule.summary, hint: rule.hint, detail, recoverable: rule.recoverable ?? "retry" };
    }
  }
  return { summary: "本轮响应失败", hint: "可点击重试；若反复出现，请展开技术详情反馈。", detail, recoverable: "retry" };
}
