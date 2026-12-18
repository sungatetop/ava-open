/**
 * CUA 预览悬浮窗（ADR-015）：独立 Tauri WebviewWindow（label=cua-preview），
 * 加载同一 bundle 经 `?window=cua-preview` 分流渲染本壳。
 *
 * 形态：默认吸附主屏右上角（置顶、不进任务栏、无预览时整窗隐藏）。每个卡片 =
 * 标题栏（关闭）+ 订阅窗口实时帧（后端 500ms 推 JPEG）+ 失败态占位（原因文案
 * + 重试）。整窗（含画面区）都是拖拽区，四边四角是系统原生缩放热区；尺寸一旦
 * 被用户调整过就不再自动跟随内容高度，并把尺寸记到本地、下次打开时恢复。
 * LRU 上限 3 / 最小尺寸 / 计时终止全部由 ava-server 保证。
 */

import { useEffect, useMemo, useRef } from "react";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { currentMonitor } from "@tauri-apps/api/window";
import { LogicalSize, PhysicalPosition } from "@tauri-apps/api/dpi";
import { ImageOff, MonitorPlay, Pin, PinOff, X } from "lucide-react";
import { Tooltip } from "../common/Tooltip";

import { connectGlobalEvents } from "../../events";
import { useCuaPreviewStore } from "../../store/cuaPreviewStore";
import { useTheme } from "../../hooks/useTheme";
import type { PreviewWindowState } from "../../types/cuaPreview";
import { ResizeHandles } from "../common/ResizeHandles";

/** 默认窗口宽度（逻辑像素）。 */
const WINDOW_WIDTH = 320;
/** 窗口内边距（卡片距窗口边缘的留白，逻辑像素）。 */
const MARGIN = 12;
const TOP_OFFSET = 48;
/** 默认形态（自动高度）的上下界：超出走内部滚动。 */
const MIN_WINDOW_HEIGHT = 140;
const MAX_WINDOW_HEIGHT = 1000;
/** 用户尺寸记忆键（逻辑像素，`{width,height}`）。 */
const SIZE_STORAGE_KEY = "cua-preview:size";
/** 程序化 setSize 之后的静默窗：此期间到达的 resize 事件不算用户拖拽。 */
const PROGRAMMATIC_SETTLE_MS = 500;

/** 记住的窗口尺寸（逻辑像素）。 */
interface SavedSize {
  width: number;
  height: number;
}

function inTauri(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** 读取记住的窗口尺寸；无记录或格式异常返回 null（回落到默认形态）。 */
function readSavedSize(): SavedSize | null {
  try {
    const raw = localStorage.getItem(SIZE_STORAGE_KEY);
    if (!raw) return null;
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null) return null;
    const { width, height } = parsed as Partial<SavedSize>;
    if (typeof width !== "number" || typeof height !== "number") return null;
    if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) {
      return null;
    }
    return { width, height };
  } catch {
    return null;
  }
}

/** 写入记住的窗口尺寸（逻辑像素）。 */
function writeSavedSize(size: SavedSize): void {
  try {
    localStorage.setItem(SIZE_STORAGE_KEY, JSON.stringify(size));
  } catch (err) {
    console.debug("[cua-preview] 记住窗口尺寸失败:", err);
  }
}

/** 失败态原因 → 中文文案（未知值兜底展示原文）。 */
const REASON_LABEL: Record<string, string> = {
  minimized: "窗口已最小化",
  capture_error: "画面捕获失败",
};

/** 单个订阅窗口卡片：标题栏 + 实时帧 / 失败占位。 */
function PreviewCard({ entry }: { entry: PreviewWindowState }) {
  const retry = useCuaPreviewStore((s) => s.retry);
  const dismiss = useCuaPreviewStore((s) => s.dismiss);
  const setPinned = useCuaPreviewStore((s) => s.setPinned);
  // 画面按订阅窗口的宽高比铺满卡片宽度：用户把窗口拉宽/拉窄时卡片自适应，
  // 不再按固定宽度算高度。
  const aspectRatio =
    entry.width > 0 && entry.height > 0 ? `${entry.width} / ${entry.height}` : "16 / 9";

  return (
    <div
      className="overflow-hidden rounded-xl border border-[var(--color-border-default)] bg-[var(--color-bg-app)]"
      data-tauri-drag-region
    >
      {/* 拖拽语义（tauri 2.10 为 target 判定）：属性必须挂在真正被点到的
          叶子元素上，父容器的属性对子元素无效。 */}
      <div className="flex h-7 shrink-0 items-center gap-1.5 px-2" data-tauri-drag-region>
        <MonitorPlay size={12} className="shrink-0 text-[var(--color-accent)]" />
        <Tooltip
          content={entry.title}
          variant="multiline"
          side="bottom"
          wrapperClassName="flex min-w-0 flex-1"
        >
          <span className="min-w-0 flex-1 truncate text-11 font-medium text-[var(--color-text-primary)]" data-tauri-drag-region>
            {entry.title}
          </span>
        </Tooltip>
        <Tooltip content={entry.pinned ? "已固定（不随空闲/回合结束自动关闭）" : "固定预览"} side="bottom" wrapperClassName="inline-flex shrink-0">
          <button
            type="button"
            aria-label={entry.pinned ? "取消固定预览" : "固定预览"}
            aria-pressed={entry.pinned}
            onClick={() => void setPinned(entry.windowKey, !entry.pinned)}
            className={
              entry.pinned
                ? "shrink-0 text-[var(--color-accent)] transition-colors"
                : "shrink-0 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-text-primary)]"
            }
          >
            {entry.pinned ? <Pin size={12} /> : <PinOff size={12} />}
          </button>
        </Tooltip>
        <button
          type="button"
          aria-label="关闭预览"
          onClick={() => void dismiss(entry.windowKey)}
          className="shrink-0 text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-text-primary)]"
        >
          <X size={12} />
        </button>
      </div>
      {entry.state === "failed" ? (
        <div className="flex flex-col items-center gap-2 bg-[var(--color-bg-secondary)] px-3 py-4">
          <ImageOff size={16} className="text-[var(--color-text-tertiary)]" />
          <span className="text-11 text-[var(--color-text-secondary)]">
            {REASON_LABEL[entry.reason ?? ""] ?? `预览中断（${entry.reason ?? "unknown"}）`}
          </span>
          <button type="button" className="btn btn-sm" onClick={() => void retry(entry.windowKey)}>
            重试
          </button>
        </div>
      ) : entry.jpeg ? (
        <img
          src={`data:image/jpeg;base64,${entry.jpeg}`}
          alt={`订阅窗口「${entry.title}」实时画面`}
          className="block w-full bg-[var(--color-bg-secondary)] object-contain"
          style={{ aspectRatio }}
          data-tauri-drag-region
          draggable={false}
        />
      ) : (
        <div
          className="flex items-center justify-center bg-[var(--color-bg-secondary)] text-11 text-[var(--color-text-tertiary)]"
          style={{ aspectRatio }}
          data-tauri-drag-region
        >
          等待首帧…
        </div>
      )}
    </div>
  );
}

export function CuaPreviewWindow() {
  useTheme();
  const previews = useCuaPreviewStore((s) => s.previews);
  const entries = useMemo(() => Object.values(previews), [previews]);
  /** 用户是否手动调整过尺寸：为真时不再自动跟随内容高度。 */
  const userSized = useRef(false);
  /** 程序化改尺寸的时间戳：此之前到达的 resize 事件不算用户拖拽。 */
  const programmaticUntil = useRef(0);

  // 透明窗口背景：露出圆角卡片外的区域（与 butler 悬浮窗同做法）。
  useEffect(() => {
    if (!inTauri()) return;
    document.documentElement.style.background = "transparent";
    document.body.style.background = "transparent";
  }, []);

  // 全局流连接：本窗口唯一消费者，自建连接、卸载即断。
  useEffect(() => {
    const conn = connectGlobalEvents({
      onEvent: (event) => {
        switch (event.type) {
          case "cua_preview_started":
          case "cua_preview_frame":
          case "cua_preview_failed":
          case "cua_preview_stopped":
          case "cua_preview_evicted":
          case "cua_preview_pinned":
            useCuaPreviewStore.getState().handleEvent(event);
            return;
          default:
            return;
        }
      },
    });
    return () => conn.close();
  }, []);

  // 挂载一次：恢复记住的尺寸（若有）并吸附主屏右上角（monitor 物理坐标经
  // scaleFactor 换算）。
  useEffect(() => {
    if (!inTauri()) return;
    void (async () => {
      const win = getCurrentWebviewWindow();
      try {
        const saved = readSavedSize();
        if (saved) {
          userSized.current = true;
          programmaticUntil.current = Date.now() + PROGRAMMATIC_SETTLE_MS;
          await win.setSize(new LogicalSize(saved.width, saved.height));
        }
        const monitor = await currentMonitor();
        if (!monitor) return;
        const scale = monitor.scaleFactor > 0 ? monitor.scaleFactor : 1;
        const width = saved?.width ?? WINDOW_WIDTH;
        await win.setPosition(
          new PhysicalPosition(
            monitor.size.width - Math.round(width * scale) - Math.round(MARGIN * scale),
            Math.round(TOP_OFFSET * scale),
          ),
        );
      } catch (err) {
        console.error("[cua-preview] 窗口定位/尺寸恢复失败:", err);
      }
    })();
  }, []);

  // 用户缩放（系统原生 resize 循环）→ 记住尺寸：拖动结束后落盘一次。
  useEffect(() => {
    if (!inTauri()) return;
    const win = getCurrentWebviewWindow();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const unlisten = win.onResized(({ payload }) => {
      if (Date.now() < programmaticUntil.current) return;
      userSized.current = true;
      if (timer) clearTimeout(timer);
      timer = setTimeout(() => {
        void (async () => {
          try {
            const scale = await win.scaleFactor();
            const logical = payload.toLogical(scale > 0 ? scale : 1);
            writeSavedSize({
              width: Math.round(logical.width),
              height: Math.round(logical.height),
            });
          } catch (err) {
            console.debug("[cua-preview] 记住窗口尺寸失败:", err);
          }
        })();
      }, 400);
    });
    return () => {
      if (timer) clearTimeout(timer);
      void unlisten.then((off) => off());
    };
  }, []);

  // 默认形态的窗口高度随卡片内容自适应（上限内）。
  const desiredHeight = useMemo(() => {
    const contentWidth = WINDOW_WIDTH - MARGIN * 2;
    const cardsHeight = entries.reduce((sum, entry) => {
      const ratio =
        entry.width > 0 && entry.height > 0 ? entry.height / entry.width : 9 / 16;
      const bodyHeight = entry.state === "failed" ? 96 : Math.max(48, Math.round(contentWidth * ratio));
      return sum + 28 + 8 + bodyHeight;
    }, 0);
    return Math.min(Math.max(cardsHeight + MARGIN * 2, MIN_WINDOW_HEIGHT), MAX_WINDOW_HEIGHT);
  }, [entries]);

  // 有订阅才显示；未被用户调整过尺寸时高度跟随内容。
  useEffect(() => {
    if (!inTauri()) return;
    void (async () => {
      try {
        const win = getCurrentWebviewWindow();
        if (!userSized.current) {
          programmaticUntil.current = Date.now() + PROGRAMMATIC_SETTLE_MS;
          await win.setSize(new LogicalSize(WINDOW_WIDTH, desiredHeight));
        }
        if (entries.length > 0) {
          await win.show();
        } else {
          await win.hide();
        }
      } catch (err) {
        console.error("[cua-preview] 窗口尺寸/显隐调整失败:", err);
      }
    })();
  }, [desiredHeight, entries.length]);

  // 拖拽区不能挂在滚动容器上：点滚动条会被当作拖动窗口。拖拽热区落在卡片
  // 本体（标题栏 + 画面 + 空态）上，留白与滚动条保持原行为。
  return (
    <div className="relative h-screen w-screen overflow-y-auto p-3">
      {entries.length === 0 ? (
        <div
          className="rounded-xl border border-[var(--color-border-default)] bg-[var(--color-bg-app)] px-3 py-4 text-center text-11 text-[var(--color-text-tertiary)]"
          data-tauri-drag-region
        >
          暂无预览订阅
        </div>
      ) : (
        <div
          className="flex flex-col gap-2"
          style={{ boxShadow: "0 2px 2px rgba(0,0,0,0.10)" }}
          data-tauri-drag-region
        >
          {entries.map((entry) => (
            <PreviewCard key={entry.windowKey} entry={entry} />
          ))}
        </div>
      )}
      {inTauri() ? <ResizeHandles /> : null}
    </div>
  );
}
