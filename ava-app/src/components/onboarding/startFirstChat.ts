import { useChatStore } from "../../store/chatStore";
import { useModelCatalogStore } from "../../store/modelCatalogStore";

/** 等待焦点落到输入区的上限：弹窗关闭动画与 Modal 焦点归还时机不确定，
 *  固定帧数/固定延时实测都会被覆盖，只能用轮询探测。 */
const FOCUS_TIMEOUT_MS = 2000;
const FOCUS_POLL_MS = 80;

/** 把焦点落到对话输入区（内容可编辑容器）。 */
function focusComposer(): boolean {
  const el = document.querySelector<HTMLElement>(".mention-editor");
  if (!el) return false;
  el.focus();
  return document.activeElement === el;
}

/** 弹窗彻底退出后再聚焦：`[role="dialog"]` 仍在场时，Modal 的焦点陷阱会把
 *  焦点抢回触发元素，此时聚焦必然失败。 */
function focusComposerWhenReady(): void {
  const deadline = Date.now() + FOCUS_TIMEOUT_MS;
  const tick = () => {
    if (!document.querySelector('[role="dialog"]') && focusComposer()) return;
    if (Date.now() >= deadline) return;
    window.setTimeout(tick, FOCUS_POLL_MS);
  };
  tick();
}

/** 模型连接完成后的一跳（UX 报告 P0-4）：无会话则建首个会话，随后聚焦输入区，
 *  让用户无需任何额外点击即可开始输入。引导弹窗末步与对话区引导条两个入口共用，
 *  幂等：已有会话时不重复创建。
 *
 *  必须先等模型目录就绪：`createNewSession` 内置模型守卫（resolveChatModelGuard）
 *  读的是目录快照，刚配置完若目录仍是旧状态会被判为「无可用模型」而静默返回，
 *  表现为「配置成功但没有建出会话」。 */
export async function startFirstChat(): Promise<void> {
  await useModelCatalogStore.getState().refresh();
  if (!useChatStore.getState().currentSessionId) {
    await useChatStore.getState().createNewSession();
  }
  focusComposerWhenReady();
}
