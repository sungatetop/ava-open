import { useEffect, useMemo, useState } from "react";
import { AlertTriangle, Shield, FileJson } from "lucide-react";
import { Modal } from "../common/Modal";
import { mcpApi } from "../../api/mcp";
import { useToastStore } from "../../store/toastStore";
import type { McpRawConfig, McpServer } from "../../types/mcp";

const DEFAULT_SAMPLE = `// 示例:
// {
//   "mcpServers": {
//     "example-server": {
//       "url": "https://mcp.example.com",
//       "headers": {
//         "Authorization": "Bearer <your-token>"
//       }
//     }
//   }
// }
`;

interface AddMcpModalProps {
  isOpen: boolean;
  onClose: () => void;
  existingNames: string[];
  onAdded: () => Promise<void> | void;
  /** 编辑模式：传入待编辑的全局 Server（名称固定，提交为整体覆盖）。 */
  editing?: McpServer | null;
}

interface ParsedServers {
  entries: Array<{ name: string; config: unknown }>;
  duplicates: string[];
}

function parseMcpJson(raw: string): ParsedServers {
  const stripped = raw
    .split("\n")
    .filter((line) => {
      const trimmed = line.trim();
      return !trimmed.startsWith("//");
    })
    .join("\n");
  const parsed = JSON.parse(stripped) as Partial<McpRawConfig>;
  if (!parsed || typeof parsed !== "object") {
    throw new Error("根节点必须是 JSON 对象");
  }
  const mcpServers = (parsed as McpRawConfig).mcpServers;
  if (!mcpServers || typeof mcpServers !== "object" || Array.isArray(mcpServers)) {
    throw new Error("缺少顶层字段 'mcpServers'（必须是对象）");
  }
  const entries: ParsedServers["entries"] = [];
  const duplicates: string[] = [];
  for (const [name, cfg] of Object.entries(mcpServers)) {
    if (entries.some((e) => e.name === name)) duplicates.push(name);
    entries.push({ name, config: cfg });
  }
  return { entries, duplicates: Array.from(new Set(duplicates)) };
}

/** 由已存在的 Server 反推粘贴格式 JSON（编辑模式预填）。 */
function serverToSample(server: McpServer): string {
  const { name, ...rest } = server;
  const body: Record<string, unknown> = { ...rest };
  if (!body.transport && (body.command || body.url)) {
    body.transport = body.url ? "http" : "stdio";
  }
  return JSON.stringify({ mcpServers: { [name || "server"]: body } }, null, 2);
}

export function AddMcpModal({ isOpen, onClose, existingNames, onAdded, editing = null }: AddMcpModalProps) {
  const { addToast } = useToastStore();
  const [raw, setRaw] = useState("");
  const [busy, setBusy] = useState(false);
  const [parseError, setParseError] = useState<string | null>(null);

  // 编辑模式打开时预填当前配置。
  useEffect(() => {
    if (isOpen && editing) {
      setRaw(serverToSample(editing));
      setParseError(null);
    }
  }, [isOpen, editing]);

  const parsed = useMemo<ParsedServers | null>(() => {
    if (!raw.trim()) {
      setParseError(null);
      return null;
    }
    try {
      const result = parseMcpJson(raw);
      setParseError(null);
      return result;
    } catch (err) {
      setParseError(String(err instanceof Error ? err.message : err));
      return null;
    }
  }, [raw]);

  // 编辑模式：仅允许恰好包含当前 Server 名称的单一配置。
  const editMismatch =
    editing && parsed
      ? parsed.entries.length !== 1 || parsed.entries[0].name !== editing.name
      : false;
  const newCount = parsed?.entries.length ?? 0;
  const overwriteNames = useMemo(() => {
    if (editing) return [];
    const set = new Set(existingNames.map((n) => n.toLowerCase()));
    return parsed?.entries.filter((e) => set.has(e.name.toLowerCase())).map((e) => e.name) ?? [];
  }, [parsed, existingNames, editing]);

  const reset = () => {
    setRaw("");
    setParseError(null);
    setBusy(false);
  };

  const handleClose = () => {
    if (busy) return;
    reset();
    onClose();
  };

  const handleConfirm = async () => {
    if (!parsed || parsed.entries.length === 0) return;
    setBusy(true);
    try {
      const successes: string[] = [];
      const failures: Array<{ name: string; error: string }> = [];
      for (const { name, config } of parsed.entries) {
        try {
          const base =
            typeof config === "object" && config !== null
              ? { ...(config as Record<string, unknown>) }
              : ({} as Record<string, unknown>);
          const payload = { ...base, name };
          // 编辑模式走整体覆盖（PUT 语义），新增模式同端点：同名即覆盖。
          await mcpApi.create(payload);
          successes.push(name);
        } catch (err) {
          failures.push({ name, error: String(err) });
        }
      }
      if (successes.length) {
        if (editing) {
          addToast("success", "已更新", `MCP Server「${editing.name}」配置已保存`);
        } else {
          addToast("success", "添加成功", `已追加 ${successes.length} 个 Server：${successes.join("、")}`);
        }
      }
      if (failures.length) {
        addToast(
          "error",
          "部分失败",
          failures.map((f) => `${f.name}：${f.error}`).join("\n"),
        );
      }
      await onAdded();
      handleClose();
    } catch (err) {
      addToast("error", editing ? "更新失败" : "追加失败", String(err));
    } finally {
      setBusy(false);
    }
  };

  const title = editing ? (
    <div className="flex items-center gap-2">
      <FileJson size={16} />
      <span>编辑 MCP Server · {editing.name}</span>
    </div>
  ) : (
    <div className="flex items-center gap-2">
      <FileJson size={16} />
      <span>手动配置 MCP Server</span>
    </div>
  );

  return (
    <Modal
      isOpen={isOpen}
      onClose={handleClose}
      title={title}
      type="prompt"
      size="2xl"
      confirmText={editing ? "保存" : "确认"}
      cancelText="取消"
      isLoading={busy}
      onConfirm={handleConfirm}
      hideCancel={false}
      closeOnBackdrop={false}
      hideFooter={false}
      message={
        editing ? (
          <div className="text-13 text-[var(--color-text-secondary)]">
            修改后保存将整体覆盖「{editing.name}」的现有配置，并立即断开重连。
          </div>
        ) : (
          <div className="text-13 text-[var(--color-text-secondary)]">
            请从 MCP Servers 的介绍页面复制配置 JSON（优先使用 NPX 或 UVX 配置），并粘贴到输入框中。
          </div>
        )
      }
    >
      <div className="space-y-3">
        <div
          className={`rounded-md border overflow-hidden ${
            parseError || editMismatch
              ? "border-[var(--color-error)]"
              : "border-[var(--color-border-default)]"
          } bg-[var(--color-bg-input)]`}
        >
          <div className="px-3 py-1.5 border-b border-[var(--color-border-subtle)] text-11 text-[var(--color-text-tertiary)] flex items-center justify-between">
            <span>原始配置（JSON）</span>
            <span>
              {parsed ? (
                <span className={editMismatch ? "text-[var(--color-error)]" : "text-[var(--color-success)]"}>
                  {newCount} 个 Server
                </span>
              ) : parseError ? (
                <span className="text-[var(--color-error)]">JSON 格式错误</span>
              ) : (
                <span>等待输入…</span>
              )}
            </span>
          </div>
          <textarea
            value={raw}
            onChange={(e) => setRaw(e.target.value)}
            spellCheck={false}
            placeholder={DEFAULT_SAMPLE}
            className="w-full h-64 min-h-[14rem] p-3 font-mono text-13 leading-6 bg-transparent text-[var(--color-text-primary)] outline-none resize-y"
          />
        </div>

        {parseError && (
          <div className="flex gap-2 rounded-sm border border-[var(--color-error)]/40 bg-[var(--color-error)]/10 px-3 py-2 text-12 text-[var(--color-error)]">
            <AlertTriangle size={14} className="mt-0.5 shrink-0" />
            <div>
              <div className="font-semibold mb-0.5">解析失败</div>
              <div className="text-12 opacity-90">{parseError}</div>
            </div>
          </div>
        )}

        {editMismatch && (
          <div className="flex gap-2 rounded-sm border border-[var(--color-error)]/40 bg-[var(--color-error)]/10 px-3 py-2 text-12 text-[var(--color-error)]">
            <AlertTriangle size={14} className="mt-0.5 shrink-0" />
            <div>
              <div className="font-semibold mb-0.5">配置目标不匹配</div>
              <div className="text-12 opacity-90">
                编辑模式下 mcpServers 必须恰好包含一个键，且名称为「{editing?.name}」（名称不支持修改）。
              </div>
            </div>
          </div>
        )}

        {parsed && overwriteNames.length > 0 && (
          <div className="flex gap-2 rounded-sm border border-[var(--color-warning)]/40 bg-[var(--color-warning)]/10 px-3 py-2 text-12 text-[var(--color-warning)]">
            <AlertTriangle size={14} className="mt-0.5 shrink-0" />
            <div>
              <div className="font-semibold mb-0.5">同名覆盖提示</div>
              <div className="text-12 opacity-90">
                以下 Server 名称已存在，确认后将被覆盖：{overwriteNames.join("、")}
              </div>
            </div>
          </div>
        )}

        {parsed && parsed.duplicates.length > 0 && (
          <div className="flex gap-2 rounded-sm border border-[var(--color-warning)]/40 bg-[var(--color-warning)]/10 px-3 py-2 text-12 text-[var(--color-warning)]">
            <AlertTriangle size={14} className="mt-0.5 shrink-0" />
            <div>
              <div className="font-semibold mb-0.5">同段 JSON 内存在重名</div>
              <div className="text-12 opacity-90">
                以下名称出现多次：{parsed.duplicates.join("、")}（以最后一条配置为准）
              </div>
            </div>
          </div>
        )}

        <div className="flex gap-2 rounded-sm border border-[var(--color-info)]/30 bg-[var(--color-info)]/10 px-3 py-2 text-12 text-[var(--color-info)]">
          <Shield size={14} className="mt-0.5 shrink-0" />
          <div>
            <div className="font-semibold mb-0.5">配置前请确认来源，甄别风险</div>
            <div className="text-12 opacity-90">
              第三方 MCP Server 可携带自定义 headers / env，请仅粘贴来自可信来源的配置。
              工具是否需要审批由会话权限模式统一管理。
            </div>
          </div>
        </div>
      </div>
    </Modal>
  );
}
