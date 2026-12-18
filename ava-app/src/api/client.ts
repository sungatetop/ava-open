// 与 ava-server 的 HTTP 客户端基础。
// 端点解析优先级：运行时注入全局（__AVA_HTTP__）→ Vite env → 开发默认 8765。
// 所有请求附加 X-Ava-Token 头（见 ava-app-design.md 第 3 节鉴权）。

const DEFAULT_HTTP = "http://127.0.0.1:8765";

function resolveHttpBase(): string {
  if (typeof window !== "undefined" && window.__AVA_HTTP__) {
    return window.__AVA_HTTP__;
  }
  if (import.meta.env.VITE_AVA_HTTP) {
    return import.meta.env.VITE_AVA_HTTP;
  }
  return DEFAULT_HTTP;
}

function resolveToken(): string {
  if (typeof window !== "undefined" && window.__AVA_TOKEN__) {
    return window.__AVA_TOKEN__;
  }
  return import.meta.env.VITE_AVA_TOKEN || "";
}

export const httpBase = resolveHttpBase();
export const token = resolveToken();

/** WS 基址缺省从 HTTP 基址推导（同 host:port，http→ws / https→wss），供
 *  events / stt 等实时通道复用：多实例部署只注入 HTTP 基址（如 8766）时，
 *  WS 不再错误落回默认 8765 端口而被目标实例拒绝（UX 缺陷 F7）。 */
export function wsBaseFromHttp(http: string): string {
  if (http.startsWith("https://")) {
    return `wss://${http.slice("https://".length)}`;
  }
  if (http.startsWith("http://")) {
    return `ws://${http.slice("http://".length)}`;
  }
  return http;
}

/** 账号级 session_token（M19 登录态），由 authStore 在登录成功后设置。 */
let sessionToken: string | null = null;
const SESSION_KEY = "ava.auth.session_token";

export function getSessionToken(): string | null {
  if (sessionToken === null) {
    try {
      sessionToken = localStorage.getItem(SESSION_KEY);
    } catch {
      sessionToken = null;
    }
  }
  return sessionToken;
}

export function setSessionToken(value: string | null): void {
  sessionToken = value;
  try {
    if (value) {
      localStorage.setItem(SESSION_KEY, value);
    } else {
      localStorage.removeItem(SESSION_KEY);
    }
  } catch {
    /* ignore */
  }
}

/** 按 HTTP 状态码生成面向用户的中文提示（接口细节只进控制台，不在界面暴露）。 */
function friendlyHttpMessage(status: number): string {
  if (status === 401) return "登录状态已失效，请重新登录。";
  if (status === 403) return "没有权限执行此操作。";
  if (status === 404) return "请求的资源不存在，可能已被删除。";
  if (status === 409) return "该用户名已被占用，请换一个。";
  if (status === 502 || status === 503 || status === 504)
    return "依赖的服务暂时不可用（如广场等外部服务未连接），请稍后重试。";
  if (status >= 500) return "服务内部错误，请稍后重试。";
  return `请求失败（错误码 ${status}），请稍后重试。`;
}

/** 从错误响应体提取可安全展示的业务消息与结构化错误码。
 *
 * 后端错误体有两种形态：JSON（`error`/`message`）与纯文本（如注册用户名
 * 冲突的 409「用户名已存在」）。只解析 JSON 会让纯文本业务消息退化成
 * 「请求失败（错误码 409）」这类不可理解的兜底文案（UX 报告 N-2），因此
 * 非 JSON 响应体按纯文本展示，并统一过滤 URL / 状态码 / HTML 等接口细节。 */
function parseErrorBody(body: string): { detail: string | null; code: string | null } {
  if (!body) return { detail: null, code: null };
  const trimmed = body.trim();
  let detail: string | null = null;
  let code: string | null = null;
  if (trimmed.startsWith("{")) {
    try {
      const parsed = JSON.parse(trimmed) as { error?: unknown; message?: unknown; code?: unknown };
      if (typeof parsed.code === "string") code = parsed.code;
      if (typeof parsed.error === "string") detail = parsed.error;
      else if (typeof parsed.message === "string") detail = parsed.message;
    } catch {
      /* 非法 JSON：走下方纯文本兜底 */
    }
  }
  if (!detail) detail = trimmed;
  if (
    !detail ||
    detail.length > 160 ||
    /https?:\/\//i.test(detail) ||
    /HTTP\s*\d{3}/i.test(detail) ||
    /[<>]/.test(detail)
  ) {
    detail = null;
  }
  return { detail, code };
}

/** 运行期 401 全局上浮（UX 评审 P0-2）：任一请求遇到登录态失效时派发，
 *  authStore 监听后统一登出并回落登录页——此前 401 仅作为普通请求异常
 *  抛给调用方，用户被困主界面、所有功能静默失败。幂等：无会话 token 或
 *  已登出状态下重复派发无副作用（监听方按当前登录态收敛）。 */
export function notifyUnauthorized(): void {
  if (typeof window === "undefined") return;
  window.dispatchEvent(new CustomEvent("ava:unauthorized"));
}

async function request<T>(path: string, options: RequestInit = {}): Promise<T> {
  const headers: Record<string, string> = {
    "Content-Type": "application/json",
    ...(options.headers as Record<string, string> | undefined),
  };
  if (token) {
    headers["X-Ava-Token"] = token;
  }
  const session = getSessionToken();
  if (session) {
    headers["Authorization"] = `Bearer ${session}`;
  }

  let res: Response;
  try {
    res = await fetch(`${httpBase}${path}`, { ...options, headers });
  } catch {
    // 网络层失败（边车未启动/断连）：统一中文语义，不暴露底层 TypeError；
    // network 标记供调用方区分「服务不可达」与业务失败（B-2 发送错误可见性）。
    const err = new Error("无法连接服务，请确认 ava-server 已启动。") as Error & {
      network?: boolean;
    };
    err.network = true;
    throw err;
  }

  if (!res.ok) {
    const body = await res.text().catch(() => "");
    // 接口路径与原始响应体仅记录到控制台便于排查，不进入面向用户的错误消息。
    console.error(`[ava-api] ${res.status} ${path}${body ? `: ${body}` : ""}`);
    if (res.status === 401 && getSessionToken()) {
      notifyUnauthorized();
    }
    const { detail, code } = parseErrorBody(body);
    const error = new Error(detail ?? friendlyHttpMessage(res.status)) as Error & {
      status?: number;
      code?: string;
    };
    error.status = res.status;
    if (code) error.code = code;
    throw error;
  }

  if (res.status === 204) {
    return undefined as T;
  }
  return (await res.json()) as T;
}

/** 将请求错误转为用户可读消息（Error 实例直接取 message，避免 "Error:" 英文前缀），供 toast 展示。 */
export function apiErrorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/** 二进制下载（群文件等），返回 Blob 供浏览器保存。 */
export async function getBlob(path: string): Promise<Blob> {
  const headers: Record<string, string> = {};
  if (token) {
    headers["X-Ava-Token"] = token;
  }
  const session = getSessionToken();
  if (session) {
    headers["Authorization"] = `Bearer ${session}`;
  }
  let res: Response;
  try {
    res = await fetch(`${httpBase}${path}`, { headers });
  } catch {
    throw new Error("无法连接服务，请确认 ava-server 已启动。");
  }
  if (!res.ok) {
    const body = await res.text().catch(() => "");
    console.error(`[ava-api] ${res.status} ${path}${body ? `: ${body}` : ""}`);
    const { detail } = parseErrorBody(body);
    throw new Error(detail ?? friendlyHttpMessage(res.status));
  }
  return res.blob();
}

/** POST JSON 请求并取回二进制响应（如 TTS 合成的 WAV 音频）。 */
export async function postBlob(path: string, body: unknown): Promise<Blob> {
  const headers: Record<string, string> = { "Content-Type": "application/json" };
  if (token) {
    headers["X-Ava-Token"] = token;
  }
  const session = getSessionToken();
  if (session) {
    headers["Authorization"] = `Bearer ${session}`;
  }
  let res: Response;
  try {
    res = await fetch(`${httpBase}${path}`, { method: "POST", headers, body: JSON.stringify(body) });
  } catch {
    throw new Error("无法连接服务，请确认 ava-server 已启动。");
  }
  if (!res.ok) {
    const errBody = await res.text().catch(() => "");
    console.error(`[ava-api] ${res.status} ${path}${errBody ? `: ${errBody}` : ""}`);
    const { detail } = parseErrorBody(errBody);
    throw new Error(detail ?? friendlyHttpMessage(res.status));
  }
  return res.blob();
}

export const api = {
  get: <T>(path: string) => request<T>(path),
  post: <T>(path: string, body?: unknown) =>
    request<T>(path, { method: "POST", body: body === undefined ? undefined : JSON.stringify(body) }),
  /** raw body 上传（附件二进制），contentType 覆盖默认 application/json；extraHeaders 追加自定义头。 */
  postRaw: <T>(
    path: string,
    body: Blob,
    contentType: string,
    extraHeaders?: Record<string, string>,
  ) =>
    request<T>(path, {
      method: "POST",
      body,
      headers: { "Content-Type": contentType, ...extraHeaders },
    }),
  put: <T>(path: string, body?: unknown) =>
    request<T>(path, { method: "PUT", body: body === undefined ? undefined : JSON.stringify(body) }),
  patch: <T>(path: string, body?: unknown) =>
    request<T>(path, { method: "PATCH", body: body === undefined ? undefined : JSON.stringify(body) }),
  delete: <T>(path: string, body?: unknown) =>
    request<T>(path, {
      method: "DELETE",
      body: body === undefined ? undefined : JSON.stringify(body),
    }),
};
