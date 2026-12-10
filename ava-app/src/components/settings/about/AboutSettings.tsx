import { RefreshCw, Download, RotateCcw, CheckCircle2, Loader2, AlertCircle, ExternalLink } from "lucide-react";
import { useUpdater } from "../../../hooks/useUpdater";
import { RELEASES_PAGE_URL } from "../../../store/updateStore";
import { openExternal } from "../../../constants/helpDoc";

function formatBytes(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(0)} KB`;
  return `${bytes} B`;
}

/** 关于：版本信息与检查更新（更新通道为 GitHub Release：Windows 应用内自动更新，macOS 检测后引导重装）。 */
export function AboutSettings() {
  const {
    status,
    currentVersion,
    available,
    manualVersion,
    progress,
    error,
    rawError,
    needsRestart,
    inTauri,
    checkForUpdate,
    downloadAndInstall,
    restartApp,
  } = useUpdater();

  const checking = status === "checking";
  const downloading = status === "downloading";
  const installing = status === "installing";
  const progressPercent =
    progress.total && progress.total > 0 ? Math.min(100, Math.round((progress.downloaded / progress.total) * 100)) : 0;

  return (
    <div className="h-full overflow-y-auto custom-scrollbar">
      <div className="mx-auto max-w-[720px] p-8">
        <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">关于</h2>
        <p className="mt-1 text-sm text-[var(--color-text-tertiary)]">版本信息与检查更新</p>

        <div className="mt-6 surface-inset-panel">
          <div className="flex items-center justify-between">
            <div>
              <div className="text-sm font-medium text-[var(--color-text-primary)]">当前版本</div>
              <div className="mt-1 text-2xl font-semibold tracking-tight text-[var(--color-text-primary)]">
                {currentVersion ? `v${currentVersion}` : "—"}
              </div>
            </div>
            <button
              onClick={() => checkForUpdate()}
              disabled={!inTauri || checking || downloading || installing}
              className="flex items-center gap-1.5 rounded-md border border-[var(--color-border-default)] px-3 py-1.5 text-sm text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] disabled:cursor-not-allowed disabled:opacity-50"
            >
              {checking ? <Loader2 size={14} className="animate-spin" /> : <RefreshCw size={14} />}
              {checking ? "检查中…" : "检查更新"}
            </button>
          </div>

          {!inTauri && (
            <div className="mt-4 text-xs text-[var(--color-text-tertiary)]">
              当前运行在浏览器环境，更新功能仅在桌面应用中可用。
            </div>
          )}

          {status === "upToDate" && (
            <div className="mt-4 flex items-center gap-2 text-sm text-[var(--color-text-secondary)]">
              <CheckCircle2 size={15} className="text-[var(--tone-green)]" />
              已是最新版本。
            </div>
          )}

          {status === "error" && (
            <div className="mt-4 flex items-start gap-2 text-sm text-[var(--color-text-secondary)]">
              <AlertCircle size={15} className="mt-0.5 shrink-0 text-[var(--color-text-tertiary)]" />
              <div className="min-w-0 flex-1">
                <span className="break-all">{error}</span>
                {rawError && (
                  <div className="mt-1 break-all text-xs leading-relaxed text-[var(--color-text-tertiary)]">
                    详细信息：{rawError}
                  </div>
                )}
              </div>
              {needsRestart && (
                <button
                  onClick={() => restartApp()}
                  className="ml-auto flex shrink-0 items-center gap-1.5 rounded-md border border-[var(--color-border-default)] px-2.5 py-1 text-xs text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                >
                  <RotateCcw size={13} />
                  重启应用
                </button>
              )}
            </div>
          )}

          {status === "available" && available && (
            <div className="mt-4 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-app)] p-4">
              <div className="flex items-center justify-between">
                <div className="text-sm font-medium text-[var(--color-text-primary)]">
                  发现新版本 v{available.version}
                </div>
                <button
                  onClick={() => downloadAndInstall()}
                  className="flex items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-3 py-1.5 text-sm font-medium text-white transition-colors hover:bg-[var(--color-accent-hover)]"
                >
                  <Download size={14} />
                  下载并安装
                </button>
              </div>
              {available.body && (
                <p className="mt-2 whitespace-pre-wrap text-xs leading-relaxed text-[var(--color-text-tertiary)]">
                  {available.body}
                </p>
              )}
            </div>
          )}

          {status === "available" && !available && manualVersion && (
            <div className="mt-4 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-app)] p-4">
              <div className="flex items-center justify-between">
                <div className="text-sm font-medium text-[var(--color-text-primary)]">
                  发现新版本 v{manualVersion}
                </div>
                <button
                  onClick={() => openExternal(RELEASES_PAGE_URL)}
                  className="flex items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-3 py-1.5 text-sm font-medium text-white transition-colors hover:bg-[var(--color-accent-hover)]"
                >
                  <ExternalLink size={14} />
                  打开下载页
                </button>
              </div>
              <p className="mt-2 text-xs leading-relaxed text-[var(--color-text-tertiary)]">
                macOS 暂不支持应用内自动更新：请前往 GitHub Releases 下载最新 DMG，用新版本替换安装即可完成升级。
              </p>
            </div>
          )}

          {downloading && (
            <div className="mt-4">
              <div className="flex items-center justify-between text-xs text-[var(--color-text-tertiary)]">
                <span>正在下载更新…</span>
                <span>
                  {formatBytes(progress.downloaded)}
                  {progress.total ? ` / ${formatBytes(progress.total)}` : ""}
                </span>
              </div>
              <div className="mt-2 h-1.5 w-full overflow-hidden rounded-full bg-[var(--color-bg-hover)]">
                <div
                  className="h-full rounded-full bg-[var(--color-accent)] transition-[width] duration-200"
                  style={{ width: `${progressPercent}%` }}
                />
              </div>
            </div>
          )}

          {installing && (
            <div className="mt-4 flex items-center gap-2 text-sm text-[var(--color-text-secondary)]">
              <Loader2 size={15} className="animate-spin" />
              正在停止后台服务并安装更新，请稍候…
            </div>
          )}

          {status === "downloaded" && (
            <div className="mt-4 flex items-center justify-between rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-app)] p-4">
              <div className="flex items-center gap-2 text-sm text-[var(--color-text-primary)]">
                <CheckCircle2 size={15} className="text-[var(--tone-green)]" />
                更新已下载，重启应用后生效。
              </div>
              <button
                onClick={() => restartApp()}
                className="flex items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-3 py-1.5 text-sm font-medium text-white transition-colors hover:bg-[var(--color-accent-hover)]"
              >
                <RotateCcw size={14} />
                重启应用
              </button>
            </div>
          )}
        </div>

        <div className="mt-6 text-xs text-[var(--color-text-tertiary)]">
          <div>Ava · 智能体工作台</div>
        </div>
      </div>
    </div>
  );
}
