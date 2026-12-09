// 从本地技能包导入技能（agentskills.io 规范打包：.zip / .skill）。
// 上传 raw 字节流至 POST /v1/skills/import?scope=…，由后端解包 + 规范校验后落盘。
import { useRef, useState } from "react";
import { AlertTriangle, FileArchive, ShieldCheck, Upload } from "lucide-react";
import { Modal } from "../common/Modal";
import { skillsApi } from "../../api/skills";
import { useToastStore } from "../../store/toastStore";
import type { SkillScope } from "../../types/skill";

interface ImportSkillModalProps {
  isOpen: boolean;
  onClose: () => void;
  onImported: () => Promise<void> | void;
}

export function ImportSkillModal({ isOpen, onClose, onImported }: ImportSkillModalProps) {
  const { addToast } = useToastStore();
  const inputRef = useRef<HTMLInputElement>(null);
  const [file, setFile] = useState<File | null>(null);
  const [scope, setScope] = useState<SkillScope>("project");
  const [busy, setBusy] = useState(false);
  const [dragOver, setDragOver] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const reset = () => {
    setFile(null);
    setScope("project");
    setBusy(false);
    setDragOver(false);
    setError(null);
  };

  const handleClose = () => {
    if (busy) return;
    reset();
    onClose();
  };

  const pickFile = (f: File | null | undefined) => {
    setError(null);
    if (!f) return;
    const ok = /\.(zip|skill)$/i.test(f.name);
    if (!ok) {
      setError("仅支持 .zip 或 .skill 技能包（agentskills 规范打包，内含 SKILL.md）。");
      return;
    }
    setFile(f);
  };

  const handleConfirm = async () => {
    if (!file) return;
    setBusy(true);
    setError(null);
    try {
      const result = await skillsApi.importSkill(file, scope);
      addToast("success", "导入成功", `技能「${result.name}」已安装到${scope === "global" ? "全局" : "项目"}并启用`);
      reset();
      await onImported();
      onClose();
    } catch (err) {
      setError(String(err instanceof Error ? err.message : err));
      setBusy(false);
    }
  };

  return (
    <Modal
      isOpen={isOpen}
      onClose={handleClose}
      title={
        <div className="flex items-center gap-2">
          <FileArchive size={16} />
          <span>从本地导入技能包</span>
        </div>
      }
      size="lg"
      type="confirm"
      confirmText="导入"
      cancelText="取消"
      isLoading={busy}
      onConfirm={handleConfirm}
      closeOnBackdrop={false}
      message={
        <div className="text-13 text-[var(--color-text-secondary)]">
          技能包需遵循 <span className="font-mono">agentskills</span> 规范打包：根目录或单一顶层目录包含
          <span className="font-mono"> SKILL.md</span>（frontmatter 必含 name / description）。
        </div>
      }
    >
      <div className="space-y-3">
        {/* 文件选择 / 拖放区 */}
        <div
          role="button"
          tabIndex={0}
          aria-label="选择技能包文件"
          onClick={() => inputRef.current?.click()}
          onKeyDown={(e) => {
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              inputRef.current?.click();
            }
          }}
          onDragOver={(e) => {
            e.preventDefault();
            setDragOver(true);
          }}
          onDragLeave={() => setDragOver(false)}
          onDrop={(e) => {
            e.preventDefault();
            setDragOver(false);
            pickFile(e.dataTransfer.files?.[0]);
          }}
          className={`flex cursor-pointer flex-col items-center gap-2 rounded-md border border-dashed px-4 py-7 text-center transition-colors ${
            dragOver
              ? "border-[var(--color-accent)] bg-[var(--color-accent-subtle)]"
              : file
                ? "border-[var(--color-success)]/60 bg-[var(--color-success)]/5"
                : "border-[var(--color-border-default)] hover:bg-[var(--color-bg-hover)]"
          }`}
        >
          <Upload size={20} className="text-[var(--color-text-tertiary)]" />
          {file ? (
            <>
              <div className="text-13 font-medium text-[var(--color-text-primary)]">{file.name}</div>
              <div className="text-12 text-[var(--color-text-tertiary)]">
                {(file.size / 1024).toFixed(1)} KB · 点击可重新选择
              </div>
            </>
          ) : (
            <>
              <div className="text-13 font-medium text-[var(--color-text-primary)]">
                点击选择或拖拽技能包到此处
              </div>
              <div className="text-12 text-[var(--color-text-tertiary)]">支持 .zip / .skill 格式</div>
            </>
          )}
          <input
            ref={inputRef}
            type="file"
            accept=".zip,.skill"
            className="hidden"
            onChange={(e) => {
              pickFile(e.target.files?.[0]);
              e.target.value = "";
            }}
          />
        </div>

        {/* 作用域选择 */}
        <div>
          <label className="mb-1 block text-12 font-semibold text-[var(--color-text-secondary)]">安装位置</label>
          <div className="flex items-center gap-2">
            {(["project", "global"] as SkillScope[]).map((sc) => (
              <button
                key={sc}
                type="button"
                onClick={() => setScope(sc)}
                className={`rounded-sm border px-3 py-1.5 text-12 font-semibold transition-colors ${
                  scope === sc
                    ? "border-[var(--color-accent)] bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                    : "border-[var(--color-border-default)] text-[var(--color-text-tertiary)]"
                }`}
              >
                {sc === "global" ? "全局（所有工作区）" : "项目（当前工作区）"}
              </button>
            ))}
          </div>
        </div>

        {error && (
          <div className="flex gap-2 rounded-sm border border-[var(--color-error)]/40 bg-[var(--color-error)]/10 px-3 py-2 text-12 text-[var(--color-error)]">
            <AlertTriangle size={14} className="mt-0.5 shrink-0" />
            <div className="whitespace-pre-wrap">{error}</div>
          </div>
        )}

        <div className="flex gap-2 rounded-sm border border-[var(--color-info)]/30 bg-[var(--color-info)]/10 px-3 py-2 text-12 text-[var(--color-info)]">
          <ShieldCheck size={14} className="mt-0.5 shrink-0" />
          <div>
            <div className="font-semibold mb-0.5">导入即启用</div>
            <div className="text-12 opacity-90">
              导入前会校验包内 SKILL.md 的 name / description 是否符合规范；同名技能已存在时将拒绝导入。
              技能中的脚本与指令请确认来自可信来源。
            </div>
          </div>
        </div>
      </div>
    </Modal>
  );
}
