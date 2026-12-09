import { create } from "zustand";
import { check, type Update, type DownloadEvent } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";
import { getVersion } from "@tauri-apps/api/app";
import { invoke } from "@tauri-apps/api/core";

/** 更新流程状态机：检查 → 可用 → 下载 → 停边车并安装 → 就绪（重启生效）。 */
export type UpdateStatus =
  | "idle"
  | "checking"
  | "upToDate"
  | "available"
  | "downloading"
  | "installing"
  | "downloaded"
  | "error";

export interface UpdateProgress {
  downloaded: number;
  total: number | null;
}

/** 是否运行在 Tauri 桌面环境（浏览器验证时 updater API 不可用）。 */
export function inTauri(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** 提取 updater 抛出的可读错误串：插件错误形如 `{ code, message }`，其余兜底 String()。 */
function stringifyUpdaterError(err: unknown): string {
  if (err && typeof err === "object" && "message" in err && typeof (err as { message: unknown }).message === "string") {
    return (err as { message: string }).message;
  }
  return String(err);
}

interface UpdateState {
  status: UpdateStatus;
  currentVersion: string;
  /** 可用更新句柄（含版本号 / 发布说明）；null 表示当前无更新。 */
  available: Update | null;
  progress: UpdateProgress;
  error: string;
  /** updater 抛出的原始错误串（含网络/签名/安装细节），用于 UI 展示辅助定位。 */
  rawError: string;
  /** 边车已停但安装失败：后端进程不在，需引导用户重启应用。 */
  needsRestart: boolean;
  checkForUpdate: () => Promise<void>;
  downloadAndInstall: () => Promise<void>;
  restartApp: () => Promise<void>;
  /** 启动静默检查结果落库：仅在无进行中流程时采纳，避免覆盖用户操作中的状态。 */
  applyStartupCheck: (update: Update | null) => void;
}

export const useUpdateStore = create<UpdateState>((set, get) => ({
  status: "idle",
  currentVersion: "",
  available: null,
  progress: { downloaded: 0, total: null },
  error: "",
  rawError: "",
  needsRestart: false,

  checkForUpdate: async () => {
    if (!inTauri()) return;
    if (get().status === "downloading" || get().status === "installing") return;
    set({ status: "checking", error: "", rawError: "" });
    try {
      const update = await check();
      set({ available: update ?? null, status: update ? "available" : "upToDate" });
    } catch (err) {
      console.error("[updater] check failed:", err);
      set({
        error: "检查更新失败，请检查网络连接后稍后重试。",
        rawError: stringifyUpdaterError(err),
        status: "error",
      });
    }
  },

  downloadAndInstall: async () => {
    const update = get().available;
    if (!update) return;
    const { status } = get();
    if (status === "downloading" || status === "installing") return;
    set({ status: "downloading", error: "", rawError: "", needsRestart: false, progress: { downloaded: 0, total: null } });
    let sidecarStopped = false;
    try {
      await update.download((event: DownloadEvent) => {
        if (event.event === "Started") {
          set({ progress: { downloaded: 0, total: event.data.contentLength ?? null } });
        } else if (event.event === "Progress") {
          set((s) => ({ progress: { ...s.progress, downloaded: s.progress.downloaded + event.data.chunkLength } }));
        }
      });
      // 下载期间边车保持在线（下载可达 100+ MB，不该让应用不可用）；
      // 安装前必须先停边车——Windows 上 updater 启动 NSIS 安装器后直接
      // std::process::exit(0)，不会触发窗口 Destroyed，边车会继续占用安装目录
      // 内的 ava-server.exe / ava-daemon.exe，导致 NSIS 覆盖文件失败、安装中止。
      set({ status: "installing" });
      await invoke("stop_sidecar");
      sidecarStopped = true;
      // Windows：install() 成功拉起安装器后即退出本进程，不会返回。
      await update.install();
      set({ status: "downloaded" });
    } catch (err) {
      console.error("[updater] download/install failed:", err);
      // stop_sidecar 已返回即说明边车确实已停，此刻后端进程不在，重试前需重启应用。
      set({
        needsRestart: sidecarStopped,
        error: sidecarStopped
          ? "更新安装未完成，后台服务已停止。请重启应用后重试。"
          : "下载更新失败，请检查网络连接后稍后重试。",
        rawError: stringifyUpdaterError(err),
        status: "error",
      });
    }
  },

  restartApp: async () => {
    await relaunch();
  },

  applyStartupCheck: (update) => {
    const { status } = get();
    if (status !== "idle" && status !== "upToDate" && status !== "available") {
      // 已有检查/下载流程进行中，丢弃启动检查结果。
      void update?.close();
      return;
    }
    set({ available: update, status: update ? "available" : "upToDate" });
  },
}));

/** 应用启动时初始化当前版本号（仅 Tauri 环境）。 */
export function initUpdateVersion(): void {
  if (!inTauri()) return;
  getVersion()
    .then((v) => useUpdateStore.setState({ currentVersion: v }))
    .catch(() => useUpdateStore.setState({ currentVersion: "" }));
}
