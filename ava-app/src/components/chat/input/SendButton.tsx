import { Send, Square } from "lucide-react";
import { Tooltip } from "../../common/Tooltip";
import type { MentionData } from "../../../utils/mentionConstants";
import { extractMentions } from "../../../utils/mentionConstants";
import type { Attachment } from "../../../types/chat";

interface SendButtonProps {
  isLoading: boolean;
  compacting: boolean;
  input: string;
  attachments?: Attachment[];
  onSend: (mentions?: MentionData[]) => void;
  onStop: () => void;
}

/**
 * 发送/停止：busy + 有输入 = 排队发送（会话结束后自动发出，warning 色 Send）；busy + 无输入 = 停止（Square）；
 * 空闲 + 有输入 = 发送；空闲 + 无输入 = 禁用。。
 */
export function SendButton({ isLoading, compacting, input, attachments, onSend, onStop }: SendButtonProps) {
  // 三态发送按钮：
  // busy + 有输入 → steer 发送（warning 色）；busy + 无输入 → 停止；空闲 + 有输入 → 发送；全空 → 禁用。
  const canSend = input.trim().length > 0 && !isLoading;
  return (
    <Tooltip
      content={
        (isLoading || compacting) && ((attachments?.length ?? 0) > 0 || input.trim().length > 0)
          ? "排队发送（会话结束后自动发送）"
          : isLoading || compacting
            ? "停止"
            : "发送"
      }
      side="top"
    >
      <button
        onClick={() => {
          const hasInput = input.trim().length > 0 || (attachments?.length ?? 0) > 0;
          if (isLoading || compacting) {
            if (hasInput) onSend(extractMentions(input));
            else onStop();
          } else if (canSend) onSend(extractMentions(input));
        }}
        disabled={!isLoading && !compacting && !canSend}
        aria-label={
          (isLoading || compacting) && ((attachments?.length ?? 0) > 0 || input.trim().length > 0)
            ? "排队发送"
            : isLoading || compacting
              ? "停止"
              : "发送"
        }
        className={`input-send-btn ${
          (isLoading || compacting) && ((attachments?.length ?? 0) > 0 || input.trim().length > 0)
            ? "input-send-btn-steer"
            : isLoading || compacting
              ? "input-send-btn-generating"
              : canSend
                ? "input-send-btn-ready"
                : ""
        }`}
      >
        {(isLoading || compacting) && !((attachments?.length ?? 0) > 0 || input.trim().length > 0) ? (
          <Square size={16} />
        ) : (
          <Send size={16} />
        )}
      </button>
    </Tooltip>
  );
}
