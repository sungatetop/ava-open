// CUA 预览悬浮窗（ADR-015）：订阅窗口截图投喂的事件契约与窗口态类型。
// 镜像 ava-server/src/cua_preview.rs 经 `/ws/events` 广播的 `cua_preview_*`
// 事件（camelCase，字段以该文件 started_event/frame_event 等 json! 为准）。

/** `cua_preview_failed` / `cua_preview_stopped` 的 reason（lenient：未知值兜底展示原文）。 */
export type CuaPreviewReason =
  | "minimized"
  | "capture_error"
  | "closed"
  | "owner_changed"
  | "turn_end"
  | "idle"
  | "disabled"
  | "dismissed";

/** 六元事件联合（主窗口与悬浮窗共用，消费端判别式收窄）。 */
export type CuaPreviewEvent =
  | { type: "cua_preview_started"; windowKey: string; title: string; pid: number; width: number; height: number; appId: string; windowTitle: string }
  | { type: "cua_preview_frame"; windowKey: string; seq: number; jpeg: string; width: number; height: number; originalWidth: number; originalHeight: number; title: string }
  | { type: "cua_preview_failed"; windowKey: string; reason: CuaPreviewReason }
  | { type: "cua_preview_stopped"; windowKey: string; reason: CuaPreviewReason }
  | { type: "cua_preview_evicted"; windowKey: string; reason: "lru" }
  | { type: "cua_preview_pinned"; windowKey: string; pinned: boolean };

/** 单个订阅窗口的预览渲染态（悬浮窗卡片）。 */
export interface PreviewWindowState {
  windowKey: string;
  /** 订阅登记时的窗口标题（frame 事件会刷新）。 */
  title: string;
  pid: number;
  appId: string;
  /** 压缩后帧尺寸（悬浮窗显示尺寸依据）。 */
  width: number;
  height: number;
  /** 捕获原始尺寸（缩放比标注用）。 */
  originalWidth: number;
  originalHeight: number;
  /** 最新一帧 JPEG base64（空串 = 尚未收到首帧）。 */
  jpeg: string;
  /** 帧序号（乱序帧丢弃依据）。 */
  seq: number;
  /** live = 正常投喂；failed = 可恢复失败（可重试）；stopped = 终态（等移除）。 */
  state: "live" | "failed" | "stopped";
  /** failed/stopped 的原因原文。 */
  reason: CuaPreviewReason | null;
  /** 用户钉住：后端豁免空闲/回合结束关闭与 LRU 驱逐（卡片固定按钮）。 */
  pinned: boolean;
}
