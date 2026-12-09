import { useCallback, useEffect, useRef, useState } from "react";
import { connectRealtime, type RealtimeHandle } from "../api/sttRealtime";
import { WORKLET_CODE, describeMicError, resampleTo16k } from "./useVoiceInput";

/**
 * 实时语音会话状态机（design docs/ava-audio/design/ava-stt-design.md §6.2）：
 * idle → connecting → live → finishing → idle | error。
 * 采集链路与听写共用（getUserMedia → AudioWorklet → 线性插值重采样 16kHz），
 * 差异在输出：攒够 ~100ms 即编码 PCM16 二进制帧经 WS 桥上行，
 * partial 增量实时回调上屏，final 终稿回调由上层插入/发送。
 */
export type RealtimeVoiceStatus = "idle" | "connecting" | "live" | "finishing" | "error";

/** 目标采样率（上游输入规格 16kHz 单声道 PCM16）。 */
const TARGET_SAMPLE_RATE = 16000;
/** 上行分片时长（100ms = 1600 帧 @16kHz）。 */
const CHUNK_FRAMES = 1600;
/** connecting 阶段超时（server 桥建上游会话失败会发 error，此为兜底）。 */
const CONNECT_TIMEOUT_MS = 8000;
/** finishing 阶段短窗口：等桥回传残余终稿后主动收尾（VAD 句终稿已在 live 期间回调）。 */
const FINISH_GRACE_MS = 600;

/** Float32 采样编码为 16-bit PCM 小端字节（无 WAV 头，桥直传上游）。 */
function encodePcm16(samples: Float32Array): ArrayBuffer {
  const buffer = new ArrayBuffer(samples.length * 2);
  const view = new DataView(buffer);
  for (let i = 0; i < samples.length; i += 1) {
    const clamped = Math.max(-1, Math.min(1, samples[i]));
    view.setInt16(i * 2, clamped < 0 ? clamped * 0x8000 : clamped * 0x7fff, true);
  }
  return buffer;
}

/**
 * 实时语音会话 Hook。
 *
 * @param onFinal 句终稿回调（live 期间逐句实时回调，上层决定插入或发送；收尾无语音时可能为空串）。
 * @returns 状态、当前草稿文本与 start / stop / cancel / clearError。
 */
export function useRealtimeVoice(onFinal: (text: string) => void) {
  const [status, setStatus] = useState<RealtimeVoiceStatus>("idle");
  const [partial, setPartial] = useState("");
  const [error, setError] = useState("");

  const statusRef = useRef<RealtimeVoiceStatus>("idle");
  const finalRef = useRef(onFinal);
  finalRef.current = onFinal;

  const handleRef = useRef<RealtimeHandle | null>(null);
  const audioCtxRef = useRef<AudioContext | null>(null);
  const streamRef = useRef<MediaStream | null>(null);
  const workletRef = useRef<AudioWorkletNode | null>(null);
  const workletUrlRef = useRef<string | null>(null);
  const sourceRateRef = useRef(TARGET_SAMPLE_RATE);
  // 未满一片的采样累积（重采样后 16kHz 域）。
  const pendingRef = useRef<Float32Array[]>([]);
  const pendingFramesRef = useRef(0);

  const setStatusSafe = useCallback((next: RealtimeVoiceStatus) => {
    statusRef.current = next;
    setStatus(next);
  }, []);

  /** 释放采集资源并关闭 WS 连接。 */
  const releaseAll = useCallback(() => {
    handleRef.current?.close();
    handleRef.current = null;
    workletRef.current?.disconnect();
    workletRef.current = null;
    streamRef.current?.getTracks().forEach((t) => t.stop());
    streamRef.current = null;
    void audioCtxRef.current?.close().catch(() => {});
    audioCtxRef.current = null;
    pendingRef.current = [];
    pendingFramesRef.current = 0;
  }, []);

  const resetToIdle = useCallback(() => {
    releaseAll();
    setPartial("");
    setStatusSafe("idle");
  }, [releaseAll, setStatusSafe]);

  /** 建立麦克风采集：getUserMedia → AudioContext + Worklet → 分片上行。 */
  const setUpAudio = useCallback(async () => {
    const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
    streamRef.current = stream;
    const ctx = new AudioContext();
    audioCtxRef.current = ctx;
    sourceRateRef.current = ctx.sampleRate;
    const blob = new Blob([WORKLET_CODE], { type: "application/javascript" });
    const url = URL.createObjectURL(blob);
    workletUrlRef.current = url;
    await ctx.audioWorklet.addModule(url);
    const node = new AudioWorkletNode(ctx, "recorder-processor");
    workletRef.current = node;
    node.port.onmessage = (event: MessageEvent<Float32Array>) => {
      if (statusRef.current !== "live") return;
      const handle = handleRef.current;
      if (!handle) return;
      const resampled = resampleTo16k(event.data, sourceRateRef.current);
      pendingRef.current.push(resampled);
      pendingFramesRef.current += resampled.length;
      if (pendingFramesRef.current < CHUNK_FRAMES) return;
      // 攒满一片：拼接 → PCM16 → 上行，保留余量。
      const merged = new Float32Array(pendingFramesRef.current);
      let offset = 0;
      for (const piece of pendingRef.current) {
        merged.set(piece, offset);
        offset += piece.length;
      }
      const sentFrames = Math.floor(merged.length / CHUNK_FRAMES) * CHUNK_FRAMES;
      handle.sendAudio(encodePcm16(merged.subarray(0, sentFrames)));
      const rest = merged.length - sentFrames;
      pendingRef.current = rest > 0 ? [merged.subarray(sentFrames)] : [];
      pendingFramesRef.current = rest;
    };
    // 仅 source → worklet（不连 destination，避免回声）。
    ctx.createMediaStreamSource(stream).connect(node);
  }, []);

  /** 开始实时会话：连 WS 桥 → 上游就绪后开麦。 */
  const start = useCallback(async () => {
    if (statusRef.current !== "idle" && statusRef.current !== "error") return;
    setStatusSafe("connecting");
    setError("");
    setPartial("");
    const connectTimer = window.setTimeout(() => {
      if (statusRef.current === "connecting") {
        releaseAll();
        setStatusSafe("error");
        setError("实时连接超时，请检查网络与设置");
      }
    }, CONNECT_TIMEOUT_MS);

    const handle = connectRealtime({
      onEvent: (event) => {
        if (event.type === "partial") {
          setPartial(event.text);
          return;
        }
        if (event.type === "final") {
          const text = event.text.trim();
          // 句终稿实时回调（live 期间逐句上屏）；草稿气泡清空等下一句。
          setPartial("");
          finalRef.current(text);
          if (statusRef.current === "finishing") {
            window.clearTimeout(connectTimer);
            resetToIdle();
          }
          return;
        }
        if (event.type === "error") {
          window.clearTimeout(connectTimer);
          releaseAll();
          setStatusSafe("error");
          setError(event.message || "实时识别失败");
        }
        // speech_started / speech_stopped 仅指示语音端点，暂不做 UI 联动。
      },
      onOpen: () => {
        // WS 桥就绪（上游会话建立成功与否由后续 error 事件告知）。
        void setUpAudio()
          .then(() => {
            window.clearTimeout(connectTimer);
            if (statusRef.current === "connecting") setStatusSafe("live");
          })
          .catch((err) => {
            window.clearTimeout(connectTimer);
            releaseAll();
            setStatusSafe("error");
            setError(describeMicError(err));
          });
      },
      onClose: () => {
        window.clearTimeout(connectTimer);
        // stop 后桥回 final 再关连接已由 final 分支收尾；此处兜底异常断开。
        if (statusRef.current !== "idle") {
          const finishing = statusRef.current === "finishing";
          releaseAll();
          if (finishing) {
            // stop 收尾窗口内的正常断开：静默回 idle。
            setStatusSafe("idle");
          } else if (statusRef.current !== "error") {
            setStatusSafe("error");
            setError("连接已断开");
          }
        }
      },
    });
    handleRef.current = handle;
  }, [releaseAll, resetToIdle, setUpAudio, setStatusSafe]);

  /** 结束会话：发 stop，短窗口内等桥回传残余终稿后静默收尾。 */
  const stop = useCallback(() => {
    if (statusRef.current !== "live") return;
    setStatusSafe("finishing");
    handleRef.current?.stop();
    window.setTimeout(() => {
      if (statusRef.current === "finishing") resetToIdle();
    }, FINISH_GRACE_MS);
  }, [resetToIdle, setStatusSafe]);

  /** 取消会话：立即关闭，不等待终稿。 */
  const cancel = useCallback(() => {
    resetToIdle();
  }, [resetToIdle]);

  const clearError = useCallback(() => {
    setError("");
    if (statusRef.current === "error") setStatusSafe("idle");
  }, [setStatusSafe]);

  // 卸载清理。
  useEffect(
    () => () => {
      handleRef.current?.close();
      workletRef.current?.disconnect();
      streamRef.current?.getTracks().forEach((t) => t.stop());
      void audioCtxRef.current?.close().catch(() => {});
      if (workletUrlRef.current) URL.revokeObjectURL(workletUrlRef.current);
    },
    [],
  );

  return { status, partial, error, start, stop, cancel, clearError };
}
