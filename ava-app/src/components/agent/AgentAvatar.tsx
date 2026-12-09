import { httpBase } from "../../api/client";

const AVATAR_BASE = "/avatars/";

/** 头像路径解析：avatar 字段三种形态——
 *  1. 预置头像文件名（如 `library/avatar_engineer.png`）→ 拼 /avatars/ 前端静态路径；
 *  2. 上传头像（`/v1/agents/avatars/...` 服务端 URL）→ 补 httpBase（API 与前端不同源）；
 *  3. 其他以 `/` 开头的绝对路径 → 原样使用。 */
export function avatarUrl(a?: string | null): string | undefined {
  if (!a) return undefined;
  if (a.startsWith("/v1/")) return `${httpBase}${a}`;
  if (a.startsWith("/")) return a;
  return `${AVATAR_BASE}${a}`;
}

/** 智能体头像：有图用图，无图回退首字占位。 */
export function AgentAvatar({ src, name }: { src?: string; name: string }) {
  return src ? (
    <img src={src} alt={name} className="h-10 w-10 shrink-0 rounded-sm object-cover" />
  ) : (
    <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-sm bg-[var(--color-bg-input)] text-15 font-semibold text-[var(--color-accent)]">
      {name.slice(0, 1)}
    </div>
  );
}
