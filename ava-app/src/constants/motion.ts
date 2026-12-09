/** 动效弹簧常量（UI 规范 R9）：拖拽/面板位移零回弹；点赞/轻交互微弹 */
export const SPRING_DRAG = { type: "spring", stiffness: 1200, damping: 80 } as const;
export const SPRING_POP = { type: "spring", stiffness: 380, damping: 18 } as const;

/** 与 --ease-spring-soft 同一条曲线（cubic-bezier(.34,1.28,.64,1)）：
 *  浮层/列表项进场，overshoot 约 4~6%，不产生「弹跳玩具感」。 */
export const EASE_SPRING_SOFT: [number, number, number, number] = [0.34, 1.28, 0.64, 1];
/** 与 --ease-out 同一条曲线：退场与大面部位移，永不过冲。 */
export const EASE_OUT: [number, number, number, number] = [0.16, 1, 0.3, 1];
