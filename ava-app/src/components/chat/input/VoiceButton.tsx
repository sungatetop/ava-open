import { AudioLines, Loader2, Mic } from "lucide-react";
import { Tooltip } from "../../common/Tooltip";
import type { VoiceInputStatus } from "../../../hooks/useVoiceInput";
import type { RealtimeVoiceStatus } from "../../../hooks/useRealtimeVoice";

interface VoiceButtonProps {
  realtimeActive: boolean;
  voiceStatus: VoiceInputStatus;
  voiceElapsedSec: number;
  rtStatus: RealtimeVoiceStatus;
  onClick: () => void;
}

/**
 * 语音入口：按能力档位分派——实时对话（流式识别，Esc 取消）或听写（点击结束并转写）。
 * 会话进行中再次点击结束；连接/转写/收尾中禁点；未配置完成时 toast 引导去设置页。
 */
export function VoiceButton({ realtimeActive, voiceStatus, voiceElapsedSec, rtStatus, onClick }: VoiceButtonProps) {
  return (
    <Tooltip
      content={
        realtimeActive
          ? rtStatus === "live"
            ? "实时识别中 — 点击结束，Esc 取消"
            : rtStatus === "connecting"
              ? "连接中…"
              : rtStatus === "finishing"
                ? "收尾中…"
                : "实时语音输入"
          : voiceStatus === "recording"
            ? `录音中 ${voiceElapsedSec}s — 点击结束并转写，Esc 取消`
            : voiceStatus === "transcribing"
              ? "转写中…"
              : "语音输入"
      }
      variant="multiline"
      side="top"
    >
      <button
        onClick={onClick}
        aria-label="语音输入"
        className={`input-action-btn ${
          (realtimeActive ? rtStatus === "live" || rtStatus === "connecting" : voiceStatus === "recording")
            ? "input-action-btn-active"
            : ""
        }`}
      >
        {realtimeActive ? (
          rtStatus === "connecting" || rtStatus === "finishing" ? (
            <Loader2 size={16} className="animate-spin" />
          ) : (
            <AudioLines
              size={16}
              className={rtStatus === "live" ? "animate-pulse text-[var(--color-error)]" : ""}
            />
          )
        ) : voiceStatus === "transcribing" ? (
          <Loader2 size={16} className="animate-spin" />
        ) : (
          <Mic
            size={16}
            className={voiceStatus === "recording" ? "animate-pulse text-[var(--color-error)]" : ""}
          />
        )}
      </button>
    </Tooltip>
  );
}
