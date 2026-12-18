// 属性面板「上次运行」页：展示该节点最近一次运行的输入/输出/耗时/tokens（读 runState）。
// 从 PropertyPanel 抽出（P1-2 文件规模治理）。
import { useOrchestrationStore } from "../../../store/orchestrationStore";
import { fmtDuration } from "../../../utils/duration";

export function LastRunPanel({ nodeId }: { nodeId: string }) {
  const runState = useOrchestrationStore((s) => s.runState);
  const output = runState?.node_outputs?.[nodeId];
  const error = runState?.node_errors?.[nodeId];
  const duration = runState?.node_durations_ms?.[nodeId];
  const usage = runState?.node_usage?.[nodeId];

  if (!runState) {
    return (
      <div className="flex-1 px-4 py-6 text-center text-11 text-[var(--color-text-tertiary)]">尚未运行过。</div>
    );
  }

  const renderVal = (v: unknown): string => {
    if (v === undefined || v === null) return "—";
    if (typeof v === "string") return v;
    try {
      return JSON.stringify(v, null, 2);
    } catch {
      return String(v);
    }
  };

  return (
    <div className="flex-1 space-y-4 overflow-y-auto px-4 py-3">
      {error ? (
        <div className="rounded-md bg-[var(--color-error-subtle)] px-3 py-2 text-12 text-[var(--color-error)]">
          {error}
        </div>
      ) : (
        <>
          <div>
            <div className="mb-1 text-11 font-semibold text-[var(--color-text-secondary)]">输出</div>
            <pre className="max-h-56 overflow-auto whitespace-pre-wrap break-words rounded-md bg-[var(--color-bg-hover)] px-3 py-2 text-11 leading-relaxed text-[var(--color-text-secondary)]">
              {renderVal(output)}
            </pre>
          </div>
          <div className="flex flex-wrap gap-x-4 gap-y-1 text-11 text-[var(--color-text-tertiary)]">
            {duration !== undefined && (
              <span>
                耗时：<span className="font-semibold text-[var(--color-text-secondary)]">{fmtDuration(duration)}</span>
              </span>
            )}
            {usage && usage.total_tokens > 0 && (
              <span>
                Tokens：
                <span className="font-semibold text-[var(--color-text-secondary)]">
                  {usage.total_tokens.toLocaleString()}
                </span>
              </span>
            )}
          </div>
        </>
      )}
    </div>
  );
}
