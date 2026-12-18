import { useEffect, useState } from "react";
import type { MutableRefObject } from "react";
import { sttApi } from "../../../api/stt";
import { useVoiceInput } from "../../../hooks/useVoiceInput";
import { useRealtimeVoice } from "../../../hooks/useRealtimeVoice";
import { useToastStore } from "../../../store/toastStore";
import type { SttSettings } from "../../../types/stt";
import type { MentionNode } from "./ContentEditableMentionInput";

/** 由外部（候选菜单 / 语音插入）调用的插入 mention 方法。 */
type InsertMentionFn = (node: MentionNode, range?: { start: number; end: number }) => void;

/**
 * 语音听写（STT）与实时对话链路：设置总开关决定麦克风入口显隐；转写文本经 insertMentionRef
 * 插入输入框光标处（不自动发送）。录音中 Esc 取消；再次点击结束并转写。
 * 实时对话：capability 选「实时对话」且实时会话开启时，麦克风入口走流式识别
 * （partial 草稿气泡实时预览，句终稿经 insertMentionRef 插入光标处，不自动发送）。
 */
export function useMessageVoice(insertMentionRef: MutableRefObject<InsertMentionFn | null>) {
  const [sttSettings, setSttSettings] = useState<SttSettings | null>(null);
  const { addToast } = useToastStore();
  useEffect(() => {
    let cancelled = false;
    sttApi
      .getSettings()
      .then((s) => {
        if (!cancelled) setSttSettings(s);
      })
      .catch(() => {
        if (!cancelled) setSttSettings(null);
      });
    return () => {
      cancelled = true;
    };
  }, []);
  const sttEnabled = sttSettings?.enabled === true;
  const sttConfigReady =
    sttEnabled &&
    (sttSettings!.mode === "provider"
      ? sttSettings!.provider.model.trim() !== ""
      : sttSettings!.local.model_id.trim() !== "");
  const {
    status: voiceStatus,
    elapsedSec: voiceElapsedSec,
    error: voiceError,
    clearError,
    start: startVoice,
    stopAndTranscribe,
    cancel: cancelVoice,
  } = useVoiceInput((text) => {
    insertMentionRef.current?.({ type: "text", id: "stt-dictation", name: "语音输入", plainText: text });
  });
  useEffect(() => {
    if (!voiceError) return;
    addToast("error", "语音输入失败", voiceError);
    clearError();
  }, [voiceError, addToast, clearError]);
  // 录音中 Esc 取消。
  useEffect(() => {
    if (voiceStatus !== "recording") return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") cancelVoice();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [voiceStatus, cancelVoice]);

  const realtimeActive =
    sttEnabled && sttSettings!.capability === "realtime" && sttSettings!.realtime.enabled;
  const rtConfigReady = sttEnabled && sttSettings!.realtime.model.trim() !== "";
  const {
    status: rtStatus,
    partial: rtPartial,
    error: rtError,
    clearError: rtClearError,
    start: rtStart,
    stop: rtStop,
    cancel: rtCancel,
  } = useRealtimeVoice((text) => {
    if (text) insertMentionRef.current?.({ type: "text", id: "stt-realtime", name: "实时语音", plainText: text });
  });
  useEffect(() => {
    if (!rtError) return;
    addToast("error", "实时语音失败", rtError);
    rtClearError();
  }, [rtError, addToast, rtClearError]);
  // 实时会话中 Esc 取消（连接中 / 识别中 / 收尾中均可）。
  useEffect(() => {
    if (rtStatus !== "connecting" && rtStatus !== "live" && rtStatus !== "finishing") return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") rtCancel();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [rtStatus, rtCancel]);

  // 语音入口：按能力档位分派——实时对话（流式识别，Esc 取消）或听写（点击结束并转写）。
  // 会话进行中再次点击结束；连接/转写/收尾中禁点；未配置完成时 toast 引导去设置页。
  const handleVoiceClick = () => {
    if (realtimeActive) {
      if (rtStatus === "live") {
        rtStop();
        return;
      }
      if (rtStatus === "connecting" || rtStatus === "finishing") return;
      // 听写会话进行中不允许并发开实时麦。
      if (voiceStatus === "recording" || voiceStatus === "transcribing") return;
      if (!rtConfigReady) {
        addToast("warning", "实时会话未配置", "请先到 设置 → 语音输入 开启实时会话并填写实时模型名");
        return;
      }
      void rtStart();
      return;
    }
    // 实时会话进行中不允许切回听写。
    if (rtStatus === "connecting" || rtStatus === "live" || rtStatus === "finishing") return;
    if (voiceStatus === "recording") {
      void stopAndTranscribe();
      return;
    }
    if (voiceStatus === "transcribing") return;
    if (!sttConfigReady) {
      addToast("warning", "语音输入未配置", "请先到 设置 → 语音输入 完成识别方式与模型配置");
      return;
    }
    void startVoice();
  };

  return { sttEnabled, realtimeActive, voiceStatus, voiceElapsedSec, rtStatus, rtPartial, handleVoiceClick };
}
