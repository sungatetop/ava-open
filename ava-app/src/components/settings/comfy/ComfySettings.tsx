import { useCallback, useEffect, useRef, useState } from "react";
import {
  Boxes,
  CircleCheck,
  CircleX,
  Image as ImageIcon,
  KeyRound,
  Loader2,
  Music,
  Play,
  Plug,
  RefreshCw,
  Trash2,
  Video,
  Wrench,
} from "lucide-react";
import { comfyApi } from "../../../api/comfy";
import type { ComfyConnection, ComfyRefreshResult, ComfyTestResult, ComfyWorkflow } from "../../../api/comfy";
import { secretsApi } from "../../../api/secrets";
import { useComfyStore } from "../../../store/comfyStore";
import { useToastStore } from "../../../store/toastStore";
import { Modal } from "../../common/Modal";
import { Tooltip } from "../../common/Tooltip";
import { ComfyRunTestModal } from "./ComfyRunTestModal";

/** 模态 → 徽章（图标 + 文案）。 */
const MODALITY_BADGES: Record<string, { icon: React.ReactNode; label: string }> = {
  image: { icon: <ImageIcon size={12} />, label: "图片" },
  video: { icon: <Video size={12} />, label: "视频" },
  audio: { icon: <Music size={12} />, label: "音频" },
};

/** ComfyUI 连接设置（设计 §7 三卡片：连接配置 / 工作流库 / Agent 工具预览）。 */
export function ComfySettings() {
  const {
    connection,
    workflows,
    loading,
    refreshing,
    refreshResult,
    load,
    refresh,
    setConnection,
    toggleTool,
  } = useComfyStore();

  // 首次挂载加载连接配置与工作流清单。
  useEffect(() => {
    load();
  }, [load]);

  return (
    <div className="h-full flex flex-col">
      {/* Header */}
      <div className="shrink-0 border-b border-[var(--color-border-subtle)] bg-[var(--color-bg-settings)] px-6 py-4">
        <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">ComfyUI 连接</h2>
        <p className="mt-1 text-xs text-[var(--color-text-tertiary)]">
          连接本机或局域网 ComfyUI 实例，把已导入的工作流作为 Agent 工具提供。
        </p>
      </div>

      <div className="flex-1 overflow-y-auto p-6 custom-scrollbar">
        <div className="mx-auto max-w-4xl space-y-5">
          <ConnectionCard connection={connection} onConnectionChange={setConnection} />
          <WorkflowLibraryCard
            workflows={workflows}
            enabled={connection?.enabled ?? false}
            loading={loading}
            refreshing={refreshing}
            refreshResult={refreshResult}
            onRefresh={refresh}
            onToggleTool={toggleTool}
          />
          <ToolPreviewCard workflows={workflows} />
        </div>
      </div>
    </div>
  );
}

/** 卡片 1：连接配置（base_url / token / 测试连接 / 启用开关）。 */
function ConnectionCard({
  connection,
  onConnectionChange,
}: {
  connection: ComfyConnection | null;
  onConnectionChange: (c: ComfyConnection) => void;
}) {
  const { addToast } = useToastStore();
  const [baseUrl, setBaseUrl] = useState("");
  const [tokenValue, setTokenValue] = useState("");
  const [busy, setBusy] = useState<"test" | "enable" | "token" | null>(null);
  const [testResult, setTestResult] = useState<
    { state: "success"; data: ComfyTestResult } | { state: "error"; message: string } | null
  >(null);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    if (connection) setBaseUrl(connection.base_url);
    return () => {
      mountedRef.current = false;
    };
  }, [connection?.base_url]); // eslint-disable-line react-hooks/exhaustive-deps

  const handleTest = async () => {
    setBusy("test");
    try {
      // 测试前先落 base_url，保证探测地址与输入框一致（允许未启用时测试）。
      const saved = await comfyApi.updateConnection({ base_url: baseUrl.trim() });
      onConnectionChange(saved);
      const result = await comfyApi.test();
      if (!mountedRef.current) return;
      setTestResult({ state: "success", data: result });
    } catch (err) {
      if (!mountedRef.current) return;
      setTestResult({ state: "error", message: String(err) });
    } finally {
      if (mountedRef.current) setBusy(null);
    }
  };

  const handleToggleEnabled = async () => {
    if (!connection) return;
    setBusy("enable");
    try {
      const saved = await comfyApi.updateConnection({ enabled: !connection.enabled });
      onConnectionChange(saved);
    } catch (err) {
      addToast("error", "保存失败", String(err));
    } finally {
      setBusy(null);
    }
  };

  const handleSaveToken = async () => {
    const v = tokenValue.trim();
    if (!v) {
      addToast("warning", "请输入 Token", "API Token 不能为空；留空则保持已配置值。");
      return;
    }
    setBusy("token");
    try {
      await secretsApi.set("comfy:api_token", v);
      addToast("success", "已保存", "ComfyUI API Token 已保存。");
      setTokenValue("");
      if (connection) onConnectionChange({ ...connection, has_token: true });
    } catch (err) {
      addToast("error", "保存失败", String(err));
    } finally {
      setBusy(null);
    }
  };

  const hasToken = connection?.has_token ?? false;

  return (
    <div className="surface-panel surface-border-default">
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-2">
          <Plug size={16} className="text-[var(--color-accent)]" />
          <span className="text-sm font-semibold text-[var(--color-text-primary)]">连接配置</span>
        </div>
        {/* 启用开关 */}
        <label className="flex cursor-pointer items-center gap-2">
          <span className="text-xs text-[var(--color-text-secondary)]">
            {connection?.enabled ? "已启用" : "未启用"}
          </span>
          <button
            onClick={handleToggleEnabled}
            disabled={busy === "enable" || !connection}
            role="switch"
            aria-checked={connection?.enabled ?? false}
            aria-label="启用 ComfyUI 连接"
            className={`relative h-5 w-9 rounded-full transition-colors disabled:opacity-50 ${
              connection?.enabled ? "bg-[var(--color-accent)]" : "bg-[var(--color-bg-hover)]"
            }`}
          >
            {busy === "enable" ? (
              <Loader2
                size={12}
                className="absolute left-1/2 top-1/2 -translate-x-1/2 -translate-y-1/2 animate-spin text-[var(--color-text-on-accent)]"
              />
            ) : (
              <span
                className={`absolute top-0.5 h-4 w-4 rounded-full bg-white shadow transition-all ${
                  connection?.enabled ? "left-[18px]" : "left-0.5"
                }`}
              />
            )}
          </button>
        </label>
      </div>
      <p className="mt-1 text-xs text-[var(--color-text-tertiary)]">
        实例地址默认 http://127.0.0.1:8188；需要鉴权时配置 API Token。
      </p>

      <div className="mt-3 space-y-3">
        {/* 实例地址 + 测试连接 */}
        <div className="flex items-center gap-2">
          <span className="w-20 shrink-0 text-xs text-[var(--color-text-tertiary)]">实例地址</span>
          <input
            type="text"
            value={baseUrl}
            onChange={(e) => setBaseUrl(e.target.value)}
            placeholder="http://127.0.0.1:8188"
            className="h-9 flex-1 field px-3 text-sm text-[var(--color-text-primary)] outline-none transition-colors placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
          />
          <button
            onClick={handleTest}
            disabled={busy === "test"}
            className="flex items-center gap-1.5 rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-3 py-2 text-sm text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-hover)] disabled:opacity-50"
          >
            {busy === "test" ? <Loader2 size={14} className="animate-spin" /> : null}
            测试连接
          </button>
        </div>

        {/* 测试结果三态 */}
        {testResult?.state === "success" && (
          <div className="flex items-center gap-1.5 rounded-md bg-[var(--color-success-subtle)] px-3 py-2 text-xs text-[var(--color-success)]">
            <CircleCheck size={14} className="shrink-0" />
            连接成功：ComfyUI {testResult.data.version ?? "未知版本"}
            {testResult.data.device ? ` · ${testResult.data.device}` : ""}
          </div>
        )}
        {testResult?.state === "error" && (
          <div className="flex items-center gap-1.5 rounded-md bg-[var(--color-error-subtle)] px-3 py-2 text-xs text-[var(--color-error)]">
            <CircleX size={14} className="shrink-0" />
            连接失败：{testResult.message}
          </div>
        )}

        {/* API Token（secrets 直写） */}
        <div className="flex items-center gap-2">
          <span className="flex w-20 shrink-0 items-center gap-1 text-xs text-[var(--color-text-tertiary)]">
            <KeyRound size={13} className="shrink-0" />
            API Token
          </span>
          <input
            type="password"
            value={tokenValue}
            onChange={(e) => setTokenValue(e.target.value)}
            placeholder={hasToken ? "已配置，输入新值以覆盖" : "可选；实例开启鉴权时填写"}
            className="h-9 flex-1 field px-3 text-sm text-[var(--color-text-primary)] outline-none transition-colors placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
          />
          <button
            onClick={handleSaveToken}
            disabled={busy === "token"}
            className="rounded-md bg-[var(--color-accent)] px-3 py-2 text-sm font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)] disabled:opacity-50"
          >
            {busy === "token" ? <Loader2 size={14} className="animate-spin" /> : "保存"}
          </button>
        </div>
      </div>
    </div>
  );
}

/** 卡片 2：工作流库（refresh + 表格 + 启用开关 + 删除）。 */
function WorkflowLibraryCard({
  workflows,
  enabled,
  loading,
  refreshing,
  refreshResult,
  onRefresh,
  onToggleTool,
}: {
  workflows: ComfyWorkflow[];
  enabled: boolean;
  loading: boolean;
  refreshing: boolean;
  refreshResult: ComfyRefreshResult | null;
  onRefresh: () => Promise<void>;
  onToggleTool: (name: string, enabledAsTool: boolean) => Promise<void>;
}) {
  const { addToast } = useToastStore();
  const [deleting, setDeleting] = useState<string | null>(null);
  /** 待确认删除的工作流名（统一 Modal 确认；原生 window.confirm 在 Tauri WebView2 中被抑制会导致未确认即删除） */
  const [pendingDelete, setPendingDelete] = useState<string | null>(null);
  /** 「运行测试」模态目标工作流名（null 关闭）。 */
  const [runningName, setRunningName] = useState<string | null>(null);
  const runningWorkflow = workflows.find((w) => w.name === runningName) ?? null;

  const handleRefresh = useCallback(async () => {
    try {
      await onRefresh();
      const r = useComfyStore.getState().refreshResult;
      if (r) {
        addToast(
          "success",
          "导入完成",
          `成功 ${r.imported.length} · 跳过 ${r.skipped.length} · 失败 ${r.failed.length}`,
        );
      }
    } catch (err) {
      addToast("error", "导入失败", String(err));
    }
  }, [onRefresh, addToast]);

  // 删除走统一确认对话框：删除入口仅打开 Modal，用户确认后才真正执行删除。
  const confirmDelete = async () => {
    const name = pendingDelete;
    if (!name) return;
    setDeleting(name);
    try {
      await comfyApi.deleteWorkflow(name);
      useComfyStore.setState((s) => ({ workflows: s.workflows.filter((w) => w.name !== name) }));
      addToast("success", "已删除", `工作流「${name}」已删除。`);
      setPendingDelete(null);
    } catch (err) {
      addToast("error", "删除失败", String(err));
      setPendingDelete(null);
    } finally {
      setDeleting(null);
    }
  };

  const enabledCount = workflows.filter((w) => w.enabled_as_tool).length;

  return (
    <div className="surface-panel surface-border-default">
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-2">
          <Boxes size={16} className="text-[var(--color-accent)]" />
          <span className="text-sm font-semibold text-[var(--color-text-primary)]">工作流库</span>
          <span className="text-xs text-[var(--color-text-tertiary)]">
            共 {workflows.length} 个 · 已启用 {enabledCount}
          </span>
        </div>
        <Tooltip content={enabled ? "从实例发现并导入工作流" : "请先启用连接"} side="top">
          <button
            onClick={handleRefresh}
            disabled={refreshing || !enabled}
            className="flex items-center gap-1.5 rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-3 py-1.5 text-xs text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-hover)] disabled:opacity-50"
          >
            {refreshing ? (
              <Loader2 size={13} className="animate-spin" />
            ) : (
              <RefreshCw size={13} />
            )}
            从实例刷新
          </button>
        </Tooltip>
      </div>

      {/* refresh 结果摘要 */}
      {refreshResult && refreshResult.warnings.length > 0 && (
        <div className="mt-3 rounded-md bg-[var(--color-warning-subtle)] px-3 py-2 text-xs text-[var(--color-warning)]">
          {refreshResult.warnings.slice(0, 3).map((w, i) => (
            <Tooltip key={i} content={w} variant="multiline" side="top" wrapperClassName="block">
              <div className="truncate">
                {w}
              </div>
            </Tooltip>
          ))}
        </div>
      )}

      {/* 未启用提示 / 表格 */}
      {!enabled ? (
        <p className="mt-4 text-xs text-[var(--color-text-tertiary)]">
          启用连接后可从实例导入工作流，并选择哪些作为 Agent 工具提供。
        </p>
      ) : workflows.length === 0 ? (
        <p className="mt-4 text-xs text-[var(--color-text-tertiary)]">
          {loading ? "加载中..." : "工作流库为空；点击「从实例刷新」导入实例 workflows 目录。"}
        </p>
      ) : (
        <div className="mt-3 space-y-2">
          {workflows.map((w) => {
            const modality = MODALITY_BADGES[w.modality] ?? {
              icon: <Boxes size={12} />,
              label: "未知",
            };
            const capabilities: string[] = [];
            if (w.has_prompt) capabilities.push("提示词");
            if (w.image_input_count > 0) capabilities.push(`图片×${w.image_input_count}`);
            if (w.has_video_input) capabilities.push("视频输入");
            if (w.has_audio_input) capabilities.push("音频输入");
            if (w.has_seed) capabilities.push("种子");
            if (w.has_size) capabilities.push("尺寸");
            return (
              <div
                key={w.name}
                className="flex items-center gap-3 rounded-md border border-[var(--color-border-subtle)] px-3 py-2"
              >
                <div className="min-w-0 flex-1">
                  <Tooltip content={w.name} variant="multiline" side="top" wrapperClassName="block">
                    <div className="truncate text-sm font-medium text-[var(--color-text-primary)]">
                      {w.name}
                    </div>
                  </Tooltip>
                  <div className="mt-1 flex flex-wrap items-center gap-1">
                    <span className="inline-flex items-center gap-1 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)] px-1.5 py-0.5 text-xs text-[var(--color-text-secondary)]">
                      {modality.icon}
                      {modality.label}
                    </span>
                    {capabilities.map((c) => (
                      <span
                        key={c}
                        className="dropzone px-1.5 py-0.5 text-xs text-[var(--color-text-tertiary)]"
                      >
                        {c}
                      </span>
                    ))}
                  </div>
                </div>
                {/* 运行测试 + 作为工具提供开关 */}
                <Tooltip content="运行测试" side="top">
                  <button
                    onClick={() => setRunningName(w.name)}
                    disabled={runningName !== null}
                    className="flex shrink-0 items-center gap-1 rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-2 py-1.5 text-xs text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-hover)] disabled:opacity-50"
                  >
                    <Play size={12} />
                    运行
                  </button>
                </Tooltip>
                <label className="flex shrink-0 cursor-pointer items-center gap-1.5">
                  <span className="text-xs text-[var(--color-text-tertiary)]">作为工具提供</span>
                  <button
                    onClick={() =>
                      onToggleTool(w.name, !w.enabled_as_tool).catch((err) =>
                        addToast("error", "更新失败", String(err)),
                      )
                    }
                    role="switch"
                    aria-checked={w.enabled_as_tool}
                    className={`relative h-5 w-9 rounded-full transition-colors ${
                      w.enabled_as_tool ? "bg-[var(--color-accent)]" : "bg-[var(--color-bg-hover)]"
                    }`}
                  >
                    <span
                      className={`absolute top-0.5 h-4 w-4 rounded-full bg-white shadow transition-all ${
                        w.enabled_as_tool ? "left-[18px]" : "left-0.5"
                      }`}
                    />
                  </button>
                </label>
                <Tooltip content="删除工作流" side="top">
                  <button
                    onClick={() => setPendingDelete(w.name)}
                    disabled={deleting === w.name}
                    aria-label="删除工作流"
                    className="shrink-0 rounded-md border border-[var(--color-error)]/20 bg-[var(--color-error-subtle)] p-1.5 text-[var(--color-error)] transition-colors hover:bg-[var(--color-error-muted)] disabled:opacity-50"
                  >
                    {deleting === w.name ? (
                      <Loader2 size={13} className="animate-spin" />
                    ) : (
                      <Trash2 size={13} />
                    )}
                  </button>
                </Tooltip>
              </div>
            );
          })}
        </div>
      )}

      {/* 运行测试模态（参数表单 + 传图 + 产物预览） */}
      {runningWorkflow && (
        <ComfyRunTestModal workflow={runningWorkflow} onClose={() => setRunningName(null)} />
      )}

      {/* 删除确认：app 统一对话框（warning 红色确认键），确认后才执行删除 */}
      <Modal
        isOpen={pendingDelete !== null}
        onClose={() => setPendingDelete(null)}
        title="删除工作流"
        type="warning"
        message={`删除工作流「${pendingDelete ?? ""}」？将同时移除本地文件与工具启用项。`}
        confirmText="删除"
        isLoading={deleting !== null}
        onConfirm={() => void confirmDelete()}
      />
    </div>
  );
}

/** 卡片 3：Agent 工具预览（只读说明）。 */
function ToolPreviewCard({ workflows }: { workflows: ComfyWorkflow[] }) {
  const enabledCount = workflows.filter((w) => w.enabled_as_tool).length;
  return (
    <div className="surface-panel surface-border-default">
      <div className="flex items-center gap-2">
        <Wrench size={16} className="text-[var(--color-accent)]" />
        <span className="text-sm font-semibold text-[var(--color-text-primary)]">
          Agent 工具预览
        </span>
        <span className="rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)] px-1.5 py-0.5 text-xs text-[var(--color-text-secondary)]">
          {enabledCount > 0 ? `${enabledCount} 个工作流已作为工具提供` : "暂无启用的工具"}
        </span>
      </div>
      <div className="mt-3 space-y-2 text-xs text-[var(--color-text-tertiary)]">
        <p>
          <code className="rounded bg-[var(--color-bg-settings-soft)] px-1 py-0.5 text-[var(--color-text-secondary)]">
            comfy_list_workflows
          </code>{" "}
          —— 列出已启用工作流及其参数目录（媒体槽位名、参数名/类型/默认值/枚举值域）。
        </p>
        <p>
          <code className="rounded bg-[var(--color-bg-settings-soft)] px-1 py-0.5 text-[var(--color-text-secondary)]">
            comfy_run_workflow
          </code>{" "}
          —— 按目录执行工作流：图片经槽位名注入，文本/数值/枚举参数带名覆盖。
        </p>
        <p>
          上方「作为工具提供」开关决定哪些工作流进入 Agent 工具面；关闭连接后工具自动注销。
        </p>
      </div>
    </div>
  );
}
