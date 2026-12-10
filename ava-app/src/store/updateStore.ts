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

/** GitHub Release 页（Windows update.json 清单所在 Release + macOS 手动重装升级入口）。 */
export const RELEASES_PAGE_URL = "https://github.com/sungatetop/ava-open/releases/latest";

/** GitHub API：最新 Release 元数据（macOS 检测新版本用；未认证限额 60 次/小时/IP，够用）。 */
const LATEST_RELEASE_API = "https://api.github.com/repos/sungatetop/ava-open/releases/latest";

/** 是否 macOS：更新策略与 Windows 不同——不走 updater 自动安装，检测到新版本后引导到 GitHub Release 下载 DMG 重装。 */
export function isMacOS(): boolean {
  return typeof navigator !== "undefined" && /Mac/.test(navigator.userAgent);
}

/** 拉取 GitHub 最新 Release 版本号（tag 去掉 v 前缀）。 */
async function fetchMacLatestVersion(): Promise<string> {
  const res = await fetch(LATEST_RELEASE_API, { headers: { Accept: "application/vnd.github+json" } });
  if (!res.ok) throw new Error(`GitHub API ${res.status}`);
  const data = (await res.json()) as { tag_name?: string };
  return (data.tag_name ?? "").replace(/^v/, "");
}

/** 语义化版本比较：a > b 返回 true；解析失败时按「字符串不等」兜底视为有更新。 */
function isNewerVersion(a: string, b: string): boolean {
  const pa = a.split(".").map((n) => Number.parseInt(n, 10));
  const pb = b.split(".").map((n) => Number.parseInt(n, 10));
  if (pa.length >= 2 && pb.length >= 2 && pa.every((n) => !Number.isNaN(n)) && pb.every((n) => !Number.isNaN(n))) {
    for (let i = 0; i < Math.max(pa.length, pb.length); i++) {
      const x = pa[i] ?? 0;
      const y = pb[i] ?? 0;
      if (x !== y) return x > y;
    }
    return false;
  }
  return a !== b;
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
  /** macOS 手动升级：检测到的新版本号（空串表示无；macOS 不走 updater 自动安装）。 */
  manualVersion: string;
  checkForUpdate: () => Promise<void>;
  downloadAndInstall: () => Promise<void>;
  restartApp: () => Promise<void>;
}

export const useUpdateStore = create<UpdateState>((set, get) => ({
  status: "idle",
  currentVersion: "",
  available: null,
  progress: { downloaded: 0, total: null },
  error: "",
  rawError: "",
  needsRestart: false,
  manualVersion: "",

  checkForUpdate: async () => {
    if (!inTauri()) return;
    if (get().status === "downloading" || get().status === "installing") return;
    set({ status: "checking", error: "", rawError: "" });
    try {
      if (isMacOS()) {
        // macOS：无应用内自动更新，走 GitHub Release 检测新版本 + 引导手动重装。
        const latest = await fetchMacLatestVersion();
        const current = get().currentVersion || (await getVersion());
        if (current) set({ currentVersion: current });
        const hasNew = current ? isNewerVersion(latest, current) : false;
        set({ manualVersion: hasNew ? latest : "", status: hasNew ? "available" : "upToDate" });
      } else {
        const update = await check();
        set({ available: update ?? null, status: update ? "available" : "upToDate" });
      }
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
}));

/** 应用启动时初始化当前版本号（仅 Tauri 环境）。 */
export function initUpdateVersion(): void {
  if (!inTauri()) return;
  getVersion()
    .then((v) => useUpdateStore.setState({ currentVersion: v }))
    .catch(() => useUpdateStore.setState({ currentVersion: "" }));
}
