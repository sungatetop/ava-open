// 组级 Key 弹层（impl-plan §2.8 P1-g-4）：PUT /v1/providers/{name}/key 批量重写
// 组内继承模型的密钥（已单独覆盖 Key 的模型不受影响）。明文不落前端 store，
// 仅在受控输入中短暂持有；保存后由后端回传实际重写条数。
import { useEffect, useState } from "react";
import { KeyRound } from "lucide-react";
import { Modal } from "../../common/Modal";
import { modelsApi } from "../../../api/models";
import type { ModelRecordDTO } from "../../../types/models";
import { useToastStore } from "../../../store/toastStore";

interface ShareKeyModalProps {
  isOpen: boolean;
  onClose: () => void;
  providerName: string;
  /** 服务商显示名（弹窗标题用）。 */
  providerLabel: string;
  /** 组内模型记录（影响面提示计数）。 */
  groupModels: ModelRecordDTO[];
  onSaved: () => void;
}

export function ShareKeyModal({ isOpen, onClose, providerName, providerLabel, groupModels, onSaved }: ShareKeyModalProps) {
  const { addToast } = useToastStore();
  const [apiKey, setApiKey] = useState("");
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    if (isOpen) setApiKey("");
  }, [isOpen]);

  const maskedCount = groupModels.filter((m) => m.apiKeyMasked).length;
  const unkeyed = groupModels.length - maskedCount;

  const save = async () => {
    if (!apiKey.trim()) return;
    setSaving(true);
    try {
      const res = await modelsApi.updateProviderKey(providerName, apiKey.trim());
      addToast(
        "success",
        "密钥已更新",
        `${providerLabel} 组内已重写 ${res.updated} 条模型密钥${unkeyed > 0 ? `，另补齐 ${unkeyed} 条未配置模型` : ""}。`,
      );
      onSaved();
      onClose();
    } catch (err) {
      addToast("error", "保存失败", String(err instanceof Error ? err.message : err));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal
      isOpen={isOpen}
      onClose={onClose}
      title={`更新「${providerLabel}」组密钥`}
      type="warning"
      confirmText="保存密钥"
      onConfirm={() => void save()}
      isLoading={saving}
      message={undefined}
    >
      <div className="space-y-3">
        <div className="flex items-start gap-2 rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-3 py-2.5 text-xs leading-relaxed text-[var(--color-text-secondary)]">
          <KeyRound size={14} className="mt-0.5 shrink-0 text-[var(--color-warning)]" />
          <span>
            组内共 <b>{groupModels.length}</b> 条模型，每条各持一份 api_key（SecretStore 键
            <code className="mx-0.5 rounded bg-[var(--color-bg-hover)] px-1 font-mono text-11">model:{providerName}:{"{model_id}"}</code>
            ）。保存 = <b>批量重写组内继承 Key 的模型</b>；已单独覆盖 Key 的模型不受影响。
            {unkeyed > 0 && <> 当前有 <b>{unkeyed}</b> 条模型未配置密钥，将随本次一并补齐。</>}
          </span>
        </div>
        <div>
          <label className="mb-1.5 block text-xs font-semibold text-[var(--color-text-primary)]">API 密钥</label>
          <input
            type="password"
            value={apiKey}
            onChange={(e) => setApiKey(e.target.value)}
            placeholder="sk-..."
            autoComplete="off"
            className="w-full field px-3 py-2 text-sm font-medium text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
          />
        </div>
      </div>
    </Modal>
  );
}
