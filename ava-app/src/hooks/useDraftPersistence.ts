import { useEffect, useRef } from "react";

/**
 * 输入草稿跨刷新持久化（对齐 dsh 会话草稿：localStorage 按会话隔离）。
 *
 * - draftKey 变化（切换会话/画布标签）：读回新 key 的草稿回填输入框；
 * - input 变化：实时写回当前 key（切 key 的同周期旧值不写入，防串话）；
 * - draftKey 为 null（会话未绑定/初始化中）：跳过持久化，仅内存态。
 *
 * 存储布局：`ava.draft.<draftKey>` → 纯文本。空草稿删除键值。
 */
export function useDraftPersistence(
  draftKey: string | null,
  input: string,
  setInput: (value: string) => void,
): void {
  // 当前生效 key（ref 与 effect 同步，供 input 写回 effect 判定是否处于切换窗口）。
  const keyRef = useRef(draftKey);

  // 切换 draftKey：加载新会话的持久化草稿（切换引发的 input 变化由本 effect 写回，幂等）。
  useEffect(() => {
    if (draftKey === keyRef.current) return;
    keyRef.current = draftKey;
    if (draftKey === null) {
      setInput("");
      return;
    }
    try {
      setInput(localStorage.getItem(`ava.draft.${draftKey}`) ?? "");
    } catch {
      // 存储不可用（隐私模式等）：草稿持久化为体验增强，静默降级内存态。
      setInput("");
    }
  }, [draftKey, setInput]);

  // input 变化：实时写回当前 key；切换窗口期（key 已变、input 仍旧值）不写入。
  useEffect(() => {
    if (draftKey === null || draftKey !== keyRef.current) return;
    try {
      if (input === "") localStorage.removeItem(`ava.draft.${draftKey}`);
      else localStorage.setItem(`ava.draft.${draftKey}`, input);
    } catch {
      // 同上，静默降级。
    }
  }, [draftKey, input]);
}
