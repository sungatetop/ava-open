// 同事群聊消息嗅探工具（纯移动自 GroupChatView.tsx，逻辑不变）。
// 无组件导出文件，与 GroupMessageRows.tsx（渲染组件）分离：组件文件混合导出
// 函数/常量会触发 react-refresh 告警。

import type { IconTone } from "../../constants/iconTones";

/** 发送者 → 语义色调（7 色 hash，稳定复现；对齐 iconTones 的飞书式克制多彩约定）。 */
const SENDER_TONES: IconTone[] = ["blue", "green", "amber", "cyan", "violet", "orange", "rose"];
export function senderTone(senderId: string): IconTone {
  let hash = 0;
  for (let i = 0; i < senderId.length; i++) hash = (hash * 31 + senderId.charCodeAt(i)) >>> 0;
  return SENDER_TONES[hash % SENDER_TONES.length];
}

/** RFC3339 → 友好时间（今日 HH:mm，否则 MM-dd HH:mm）。 */
export function formatTime(rfc3339: string): string {
  const date = new Date(rfc3339);
  if (Number.isNaN(date.getTime())) return "";
  const now = new Date();
  const sameDay =
    date.getFullYear() === now.getFullYear() &&
    date.getMonth() === now.getMonth() &&
    date.getDate() === now.getDate();
  const hm = `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
  if (sameDay) return hm;
  return `${String(date.getMonth() + 1).padStart(2, "0")}-${String(date.getDate()).padStart(2, "0")} ${hm}`;
}

/** 正则元字符转义（动态成员名拼接用）。 */
function escapeRegExp(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/** 裸 @ 成员名匹配正则：无 agent_id token 的 @名字（智能体回复/REST 直发）按成员名高亮。
 *  名字含空格时同时生成去空格变体（「Ava 主实例」↔「Ava主实例」）；长名优先，避免短名前缀遮蔽长名。 */
export function plainMentionRegexFor(names: string[]): RegExp | null {
  const variants = new Set<string>();
  for (const name of names) {
    const trimmed = name.trim();
    if (trimmed) variants.add(trimmed);
    const collapsed = trimmed.replace(/\s+/g, "");
    if (collapsed) variants.add(collapsed);
  }
  if (variants.size === 0) return null;
  const alts = [...variants].sort((a, b) => b.length - a.length).map(escapeRegExp);
  return new RegExp(`(?<![\\w@])@(${alts.join("|")})`, "gu");
}

/** 群文件引用路径匹配：正文中的裸路径 `groups/g-<gid>/<文件名>`（群资源区引用），
 *  渲染为可点击文件 chip（点击下载）；gid 段限定 `g-` 前缀避免误伤普通文本。 */
export const GROUP_PATH_REGEX = /groups\/g-[0-9a-f][0-9a-f-]*\/[^\s`'"<>）)】，。；！？]+/gu;
