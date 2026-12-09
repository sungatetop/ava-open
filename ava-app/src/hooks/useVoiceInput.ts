import { useCallback, useEffect, useRef, useState } from "react";
import { sttApi } from "../api/stt";

/**
 * 听写录音状态机（design docs/ava-audio/design/ava-stt-design.md §6.2）：
 * idle → requesting → recording → transcribing → idle | error。
 * 采集链路：getUserMedia → AudioContext → AudioWorklet 累积 Float32 →
 * 线性插值重采样 16kHz → PCM16 单声道 WAV。
 */
export type VoiceInputStatus = "idle" | "requesting" | "recording" | "transcribing" | "error";

/** 目标采样率（STT 输入规格）。 */
const TARGET_SAMPLE_RATE = 16000;
/** 最短有效时长（秒）：低于该值的录音直接丢弃。 */
const MIN_DURATION_SEC = 0.5;
/** 最长录音时长（秒）：达到后自动截断转写。 */
const MAX_DURATION_SEC = 60;

/** AudioWorklet 处理器源码：把每个音频块拷贝后上抛（Blob URL 加载，避免额外资源文件）。
 *  实时链路（useRealtimeVoice）共用同一采集处理器。 */
export const WORKLET_CODE = `
class RecorderProcessor extends AudioWorkletProcessor {
  process(inputs) {
    const channel = inputs[0] && inputs[0][0];
    if (channel) this.port.postMessage(channel.slice(0));
    return true;
  }
}
registerProcessor('recorder-processor', RecorderProcessor);
`;

/** 计算一组音频块的 RMS 电平（0–1，供录音动效）。 */
function rmsLevel(chunks: Float32Array[]): number {
  let sum = 0;
  let count = 0;
  for (const chunk of chunks) {
    for (let i = 0; i < chunk.length; i += 4) {
      sum += chunk[i] * chunk[i];
      count += 1;
    }
  }
  return count === 0 ? 0 : Math.min(1, Math.sqrt(sum / count) * 4);
}

/** 线性插值重采样单声道数据到 16kHz。 */
export function resampleTo16k(input: Float32Array, sourceRate: number): Float32Array {
  if (sourceRate === TARGET_SAMPLE_RATE) return input;
  const ratio = sourceRate / TARGET_SAMPLE_RATE;
  const outLength = Math.floor(input.length / ratio);
  const output = new Float32Array(outLength);
  for (let i = 0; i < outLength; i += 1) {
    const pos = i * ratio;
    const left = Math.floor(pos);
    const right = Math.min(left + 1, input.length - 1);
    const frac = pos - left;
    output[i] = input[left] * (1 - frac) + input[right] * frac;
  }
  return output;
}

/** Float32 单声道采样编码为 16-bit PCM WAV 字节。 */
function encodeWav(samples: Float32Array, sampleRate: number): Blob {
  const buffer = new ArrayBuffer(44 + samples.length * 2);
  const view = new DataView(buffer);
  const writeString = (offset: number, text: string) => {
    for (let i = 0; i < text.length; i += 1) view.setUint8(offset + i, text.charCodeAt(i));
  };
  writeString(0, "RIFF");
  view.setUint32(4, 36 + samples.length * 2, true);
  writeString(8, "WAVE");
  writeString(12, "fmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true); // PCM
  view.setUint16(22, 1, true); // 单声道
  view.setUint32(24, sampleRate, true);
  view.setUint32(28, sampleRate * 2, true); // 字节率 = rate * 2 bytes
  view.setUint16(32, 2, true); // 块对齐
  view.setUint16(34, 16, true); // 位深
  writeString(36, "data");
  view.setUint32(40, samples.length * 2, true);
  for (let i = 0; i < samples.length; i += 1) {
    const clamped = Math.max(-1, Math.min(1, samples[i]));
    view.setInt16(44 + i * 2, clamped < 0 ? clamped * 0x8000 : clamped * 0x7fff, true);
  }
  return new Blob([buffer], { type: "audio/wav" });
}

/**
 * 将 getUserMedia 启动失败映射为友好提示：按 DOMException.name 优先分支
 * （权限 / 设备不存在 / 设备被占用），message 字符串匹配兜底兼容老实现，
 * 其余原样透传（听写与实时语音共用，见 useRealtimeVoice）。
 */
export function describeMicError(err: unknown): string {
  const name = err instanceof DOMException ? err.name : "";
  const message = err instanceof Error ? err.message : String(err);
  if (
    name === "NotAllowedError" ||
    name === "SecurityError" ||
    message.includes("Permission") ||
    message.includes("denied")
  ) {
    return "麦克风权限被拒绝，请在系统设置中允许后重试";
  }
  if (name === "NotFoundError" || name === "DevicesNotFoundError") {
    return "未找到麦克风设备，请检查设备连接或在系统设置中选择输入设备";
  }
  if (name === "NotReadableError" || name === "TrackStartError") {
    return "麦克风被其他应用占用，请关闭占用后重试";
  }
  return `录音启动失败: ${message}`;
}

/**
 * 转写失败原因映射（ava-server /v1/stt/transcribe 的错误消息 → 中文指引）。
 * 常见 400：本地模式录音纯静音（未收音/麦克风选错设备）、模型文件缺失或损坏、
 * 识别方式为供应商但未配置 Key。未命中映射的原样透传（服务端消息已可读）。
 */
export function describeTranscribeError(message: string): string {
  if (/no speech detected|audio shorter/i.test(message)) {
    return "未识别到语音内容，请对准麦克风说话后再试（并检查系统输入设备是否正确）";
  }
  if (/model file missing|failed to load|failed to create|ModelNotReady/i.test(message)) {
    return "本地模型未就绪，请到 设置 → 语音输入 重新下载模型";
  }
  if (/供应商|API Key|Auth/i.test(message)) {
    return message.includes("供应商") || message.includes("API Key")
      ? message
      : "转写服务未配置，请到 设置 → 语音输入 检查识别方式与供应商";
  }
  return message;
}

/**
 * 听写录音 Hook。
 *
 * @param onTranscribed 转写成功回调（文本插入输入框光标处，不自动发送）。
 * @returns 状态、电平、已录秒数与 start / stopAndTranscribe / cancel / clearError。
 */
export function useVoiceInput(onTranscribed: (text: string) => void) {
  const [status, setStatus] = useState<VoiceInputStatus>("idle");
  const [level, setLevel] = useState(0);
  const [elapsedSec, setElapsedSec] = useState(0);
  const [error, setError] = useState("");

  const chunksRef = useRef<Float32Array[]>([]);
  const audioCtxRef = useRef<AudioContext | null>(null);
  const streamRef = useRef<MediaStream | null>(null);
  const workletRef = useRef<AudioWorkletNode | null>(null);
  const workletUrlRef = useRef<string | null>(null);
  const startedAtRef = useRef(0);
  const statusRef = useRef<VoiceInputStatus>("idle");
  const transcribedRef = useRef(onTranscribed);
  transcribedRef.current = onTranscribed;

  const setVoiceStatus = useCallback((next: VoiceInputStatus) => {
    statusRef.current = next;
    setStatus(next);
  }, []);

  /** 释放采集资源（停止轨道 / 断开 worklet / 关闭 AudioContext）。 */
  const releaseAudio = useCallback(() => {
    workletRef.current?.disconnect();
    workletRef.current = null;
    streamRef.current?.getTracks().forEach((t) => t.stop());
    streamRef.current = null;
    void audioCtxRef.current?.close().catch(() => {});
    audioCtxRef.current = null;
    setLevel(0);
  }, []);

  /** 取消录音：释放资源回到 idle，不转写。 */
  const cancel = useCallback(() => {
    releaseAudio();
    chunksRef.current = [];
    setElapsedSec(0);
    setVoiceStatus("idle");
  }, [releaseAudio, setVoiceStatus]);

  /** 停止录音并转写：编码 WAV → POST /v1/stt/transcribe → 回调。 */
  const stopAndTranscribe = useCallback(async () => {
    if (statusRef.current !== "recording") return;
    const durationSec = (Date.now() - startedAtRef.current) / 1000;
    // releaseAudio 会关闭 AudioContext 并置空引用，采样率须在其之前捕获。
    const sourceRate = audioCtxRef.current?.sampleRate ?? TARGET_SAMPLE_RATE;
    releaseAudio();
    const chunks = chunksRef.current;
    chunksRef.current = [];
    setElapsedSec(0);
    if (durationSec < MIN_DURATION_SEC || chunks.length === 0) {
      setVoiceStatus("idle");
      setError("录音时间过短，已丢弃");
      return;
    }
    setVoiceStatus("transcribing");
    try {
      const totalLength = chunks.reduce((acc, c) => acc + c.length, 0);
      const merged = new Float32Array(totalLength);
      let offset = 0;
      for (const chunk of chunks) {
        merged.set(chunk, offset);
        offset += chunk.length;
      }
      const wav = encodeWav(resampleTo16k(merged, sourceRate), TARGET_SAMPLE_RATE);
      const { text } = await sttApi.transcribe(wav);
      const trimmed = text.trim();
      setVoiceStatus("idle");
      if (trimmed) transcribedRef.current(trimmed);
    } catch (err) {
      setVoiceStatus("error");
      setError(describeTranscribeError(err instanceof Error ? err.message : String(err)));
    }
  }, [releaseAudio, setVoiceStatus]);

  /** 开始录音：请求麦克风 → 建 AudioContext + AudioWorklet 累积采样。 */
  const start = useCallback(async () => {
    if (statusRef.current !== "idle" && statusRef.current !== "error") return;
    setVoiceStatus("requesting");
    setError("");
    try {
      const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
      streamRef.current = stream;
      const ctx = new AudioContext();
      audioCtxRef.current = ctx;
      // AudioWorklet 模块经 Blob URL 内联加载（无需额外静态资源）。
      const blob = new Blob([WORKLET_CODE], { type: "application/javascript" });
      const url = URL.createObjectURL(blob);
      workletUrlRef.current = url;
      await ctx.audioWorklet.addModule(url);
      const node = new AudioWorkletNode(ctx, "recorder-processor");
      workletRef.current = node;
      chunksRef.current = [];
      startedAtRef.current = Date.now();
      setElapsedSec(0);
      node.port.onmessage = (event: MessageEvent<Float32Array>) => {
        if (statusRef.current !== "recording") return;
        const chunk = event.data;
        chunksRef.current.push(chunk);
        // 电平表节流（~100ms 更新一次，避免高频 setState）。
        if (chunksRef.current.length % 40 === 0) setLevel(rmsLevel(chunksRef.current.slice(-40)));
      };
      // 仅 source → worklet（不连 destination，避免录音回放回声）。
      ctx.createMediaStreamSource(stream).connect(node);
      setVoiceStatus("recording");
    } catch (err) {
      releaseAudio();
      setVoiceStatus("error");
      setError(describeMicError(err));
    }
  }, [releaseAudio, setVoiceStatus]);

  // 计时与超长截断：recording 期间每 250ms 刷新秒数，达上限自动转写。
  useEffect(() => {
    if (status !== "recording") return;
    const timer = window.setInterval(() => {
      const sec = (Date.now() - startedAtRef.current) / 1000;
      setElapsedSec(Math.floor(sec));
      if (sec >= MAX_DURATION_SEC) void stopAndTranscribe();
    }, 250);
    return () => window.clearInterval(timer);
  }, [status, stopAndTranscribe]);

  // 卸载清理：释放麦克风与 AudioContext。
  useEffect(
    () => () => {
      workletRef.current?.disconnect();
      streamRef.current?.getTracks().forEach((t) => t.stop());
      void audioCtxRef.current?.close().catch(() => {});
      if (workletUrlRef.current) URL.revokeObjectURL(workletUrlRef.current);
    },
    [],
  );

  const clearError = useCallback(() => {
    setError("");
    if (statusRef.current === "error") setVoiceStatus("idle");
  }, [setVoiceStatus]);

  return { status, level, elapsedSec, error, start, stopAndTranscribe, cancel, clearError };
}
