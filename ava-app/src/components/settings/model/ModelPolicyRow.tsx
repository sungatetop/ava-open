// 核心模型设定·场景策略行（impl-plan P2-d-1）：
// 对话 / 标题生成两行，行式管理全局模型策略（后端 model_policy 表单源）。
// - 对话行保持 dsh 式「选择即设默认」：POST /v1/models/default（后端单源写
//   policy.conversation，与聊天输入框展示的全局默认同一写入口）。
// - 标题生成行走 PUT /v1/model-policy（支持清空 → null，读取链自动回退）。
// - 嵌入模型行暂未展示：向量化消费端尚未落地（记忆检索为确定性全文检索），
//   后端 policy.embedding 白名单保留，待向量化管道就绪后恢复此行。
// 复用 ModelPicker；标题行全量 chat 可选。
import type { ModelPolicy, ModelRecordDTO } from "../../../types/models";
import { ModelPicker } from "./ModelPicker";
import { useToastStore } from "../../../store/toastStore";
import { modelsApi } from "../../../api/models";

const chatOnly = (m: ModelRecordDTO) => m.kind === "chat";

interface ModelPolicyRowProps {
  policy: ModelPolicy;
  /** 策略写入成功后由父级刷新 catalog。 */
  onChanged: () => void;
}

export function ModelPolicyRow({ policy, onChanged }: ModelPolicyRowProps) {
  const { addToast } = useToastStore();

  const setScene = async (
    scene: "conversation" | "autotitle",
    modelId: string | null,
    label: string,
  ) => {
    try {
      if (scene === "conversation") {
        // 对话行「选择即设默认」：与全局默认同一端点（后端写 policy.conversation）。
        if (!modelId) return;
        await modelsApi.setDefault(modelId);
        addToast("success", "已设为默认", `默认模型已切换为 ${modelId}。`);
      } else {
        await modelsApi.setPolicy(scene, modelId);
        addToast(
          "success",
          modelId ? "策略已更新" : "策略已清空",
          modelId ? `${label}模型已设为 ${modelId}。` : `${label}策略已清空（自动回退对话默认）。`,
        );
      }
      onChanged();
    } catch (err) {
      addToast("error", "设置失败", String(err instanceof Error ? err.message : err));
    }
  };

  const rows: {
    scene: "conversation" | "autotitle";
    label: string;
    desc: string;
    value: string | undefined;
    filter: (m: ModelRecordDTO) => boolean;
    allowEmpty?: boolean;
  }[] = [
    {
      scene: "conversation",
      label: "对话模型",
      desc: "新会话默认使用的模型；会话内可临时切换",
      value: policy.conversation,
      filter: chatOnly,
    },
    {
      scene: "autotitle",
      label: "标题生成",
      desc: "会话标题自动生成；留空回退对话模型",
      value: policy.autotitle,
      filter: chatOnly,
      allowEmpty: true,
    },
  ];

  return (
    <div className="space-y-4">
      {rows.map((row) => (
        <div key={row.scene}>
          {/* 槽位状态徽标（UX 报告 P2-3）：明确「已配置/未配置」与当前生效值，
              设置后标签转为强调色，避免用户看不出槽位是否已启用。 */}
          <div className="mb-2 flex items-center justify-between gap-3">
            <label
              className="text-sm font-semibold"
              style={{
                color: row.value
                  ? "var(--color-accent)"
                  : "var(--color-text-primary)",
              }}
            >
              {row.label}
            </label>
            <span className="inline-flex items-center gap-1.5 text-11 text-[var(--color-text-tertiary)]">
              <span
                aria-hidden
                className="h-1.5 w-1.5 rounded-full"
                style={{
                  background: row.value
                    ? "var(--color-accent)"
                    : "var(--color-border-default)",
                }}
              />
              {row.value ? "已配置" : "未配置"}
            </span>
          </div>
          <ModelPicker
            value={row.value ?? ""}
            onChange={(id) => void setScene(row.scene, id || null, row.label)}
            filter={row.filter}
            allowEmpty={row.allowEmpty}
            emptyLabel={row.allowEmpty ? "未配置（回退对话模型）" : "选择模型"}
            placeholder={row.allowEmpty ? "未配置（回退对话模型）" : "选择模型"}
          />
          <p className="mt-1.5 text-11 text-[var(--color-text-tertiary)]">{row.desc}</p>
        </div>
      ))}
    </div>
  );
}
