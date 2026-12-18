/**
 * 动效参数出口（ADR-015：CSS 是唯一真源）。
 *
 * - 时长与可贝塞尔化曲线：运行时读取 `design-tokens.css` 的 `--duration-*` / `--ease-*`，
 *   本文件不再硬编码这些数值；读不到时用同值兜底（如样式尚未注入的非浏览器环境）。
 *   `main.tsx` 已将 `index.css` 提到 App 之前导入，保证模块求值时 token 已注入。
 * - 弹簧物理参数 `stiffness` / `damping`：**受控例外**（ADR-015 D2）——CSS 无法表达，
 *   这是本文件唯一允许出现的裸数值。
 */

type Bezier = [number, number, number, number];

function cssVar(name: string, fallback: string): string {
  if (typeof document === "undefined") return fallback;
  const raw = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  return raw || fallback;
}

/** `cubic-bezier(a, b, c, d)` → framer-motion 需要的四元组。 */
function readBezier(name: string, fallback: Bezier): Bezier {
  const match = cssVar(name, "").match(
    /cubic-bezier\(\s*(-?[\d.]+)\s*,\s*(-?[\d.]+)\s*,\s*(-?[\d.]+)\s*,\s*(-?[\d.]+)\s*\)/,
  );
  if (!match) return fallback;
  return [Number(match[1]), Number(match[2]), Number(match[3]), Number(match[4])];
}

/** `120ms` / `0.12s` → framer-motion 需要的秒。 */
function readDuration(name: string, fallback: number): number {
  const raw = cssVar(name, "");
  const ms = raw.match(/^([\d.]+)ms$/);
  if (ms) return Number(ms[1]) / 1000;
  const sec = raw.match(/^([\d.]+)s$/);
  if (sec) return Number(sec[1]);
  return fallback;
}

export const DURATION_MICRO = readDuration("--duration-micro", 0.08);
export const DURATION_FAST = readDuration("--duration-fast", 0.12);
export const DURATION_NORMAL = readDuration("--duration-normal", 0.2);
export const DURATION_SLOW = readDuration("--duration-slow", 0.3);

/** 拖拽/面板位移零回弹；点赞等轻交互微弹。 */
export const SPRING_DRAG = { type: "spring", stiffness: 1200, damping: 80 } as const;
export const SPRING_POP = { type: "spring", stiffness: 380, damping: 18 } as const;

/** `--ease-spring-soft`：浮层/列表项进场，overshoot 约 4~6%，不产生「弹跳玩具感」。 */
export const EASE_SPRING_SOFT: Bezier = readBezier("--ease-spring-soft", [0.34, 1.28, 0.64, 1]);
/** `--ease-out`：退场与大面部位移，永不过冲。 */
export const EASE_OUT: Bezier = readBezier("--ease-out", [0.16, 1, 0.3, 1]);

/** 视图级进场（`--duration-normal` + `--ease-out`）：opacity + 6px 上移，不做缩放。
 *  整页缩放会让正文在动画中途重新排版；所有主视图统一在 routes 层消费。 */
export const VIEW_ENTER = { duration: DURATION_NORMAL, ease: EASE_OUT } as const;

/** 内容区交叉淡入（`--duration-fast` + `--ease-out`），不做位移。
 *  ADR-015 D5：Canvas tab 切换等重内容统一 120ms 淡入，避免 webview/Monaco 重挂载与原生层抖动。 */
export const TRANSITION_CROSSFADE = { duration: DURATION_FAST, ease: EASE_OUT } as const;

