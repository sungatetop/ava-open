import { useEffect, useMemo, useState } from "react";
import { filesApi } from "../../api/files";
import { normalizePath } from "../../utils/asset";
import { useServeToken } from "../../hooks/useServeToken";

/**
 * 判断 content 是否为可直接加载的 URL（http/data/blob 开头）。
 * 否则视为本地路径，需要经后端 base64 API 加载。
 */
function isRemoteOrDataUrl(content: string): boolean {
  return /^(https?:\/\/|data:|blob:)/i.test(content.trim());
}

/**
 * 判断字符串是否为 base64 内容（含可选 data: 前缀）。
 * 长度阈值避免把短路径误判为 base64。
 */
function isBase64Like(s: string): boolean {
  const t = s.trim();
  if (!t) return false;
  const body = t.startsWith("data:") ? t.split(",").slice(1).join(",") : t;
  if (!body) return false;
  return body.length >= 16 && /^[A-Za-z0-9+/=\s]+$/.test(body);
}

/** 剥离 data URI 前缀，返回纯 base64。 */
function stripDataPrefix(s: string): string {
  return s.startsWith("data:") ? s.split(",").slice(1).join(",") : s;
}

/**
 * 解析二进制工件 content 为纯 base64 payload：
 * - 已是 base64 / data URI 直接使用；
 * - 否则视为本地路径，经 /v1/files/base64 加载。
 */
export function useLoadableBase64(content: string, workspacePath?: string): {
  payload: string;
  state: "loading" | "ready" | "error";
} {
  const [payload, setPayload] = useState<string>(content);
  const [state, setState] = useState<"loading" | "ready" | "error">("ready");

  useEffect(() => {
    const trimmed = content.trim();
    if (!trimmed) {
      setState("error");
      return;
    }
    if (isRemoteOrDataUrl(trimmed) || isBase64Like(trimmed)) {
      setPayload(stripDataPrefix(trimmed));
      setState("ready");
      return;
    }
    let cancelled = false;
    setState("loading");
    filesApi
      .readBase64(trimmed, workspacePath)
      .then((res) => {
        if (cancelled) return;
        setPayload(res.base64);
        setState("ready");
      })
      .catch(() => {
        if (cancelled) return;
        setState("error");
      });
    return () => {
      cancelled = true;
    };
  }, [content, workspacePath]);

  return { payload, state };
}

/**
 * 将工件 content 解析为可加载的 src：
 * - 远端/内联 URL 直接使用；
 * - 本地路径经 /v1/files/serve/{token}/* 镜像端点流式服务（Range 断点续播、MIME 推断、
 *   渐进加载，不整读进内存——媒体（音视频/图片/PDF）一律禁走 base64 data URI）。
 *   不走 /v1/files/raw：<img>/<video>/<audio> 跨源加载无法携带 X-Ava-Token 请求头，
 *   会被登录门禁 401（JSON 响应），进而被 Chromium ORB 拦截（ERR_BLOCKED_BY_ORB）；
 *   serve 端点 token 内嵌 URL、免登录门禁，MIME/Range 语义与 raw 一致。
 * token 未就绪时保持 loading（模块级缓存，仅首访多一跳）。
 */
export function useLoadableSrc(content: string, workspacePath?: string): { src: string; state: "loading" | "ready" | "error" } {
  const serveToken = useServeToken();
  return useMemo(() => {
    const trimmed = content.trim();
    if (!trimmed || isRemoteOrDataUrl(trimmed)) return { src: trimmed, state: "ready" as const };
    const abs = normalizePath(trimmed, workspacePath ?? "");
    if (!abs) return { src: "", state: "error" as const };
    if (!serveToken) return { src: "", state: "loading" as const };
    return { src: filesApi.serveUrl(abs, serveToken), state: "ready" as const };
  }, [content, workspacePath, serveToken]);
}

/**
 * 解析 PDF 预览源：
 * - http/blob URL 直接使用；
 * - 本地路径经 /v1/files/serve/{token}/* 镜像端点流式服务（Chromium 内置 PDF 查看器
 *   可直接加载 http URL，免 base64 整读 + Blob 内存副本；不走 raw 端点的原因同
 *   useLoadableSrc——iframe 跨源加载带不上 X-Ava-Token 头，401 响应被 ORB 拦截）；
 * - data: URI 经 atob 转 Blob URL（内置 PDF 查看器不支持 data: URI）。
 */
export function usePdfObjectUrl(content: string, workspacePath?: string): {
  src: string;
  state: "loading" | "ready" | "error";
} {
  const serveToken = useServeToken();
  const [src, setSrc] = useState<string>("");
  const [state, setState] = useState<"loading" | "ready" | "error">("loading");

  useEffect(() => {
    const trimmed = content.trim();
    if (!trimmed) {
      setState("error");
      return;
    }
    if (!trimmed.startsWith("data:")) {
      if (isRemoteOrDataUrl(trimmed)) {
        setSrc(trimmed);
        setState("ready");
        return;
      }
      const abs = normalizePath(trimmed, workspacePath ?? "");
      if (!abs || !serveToken) {
        setSrc("");
        setState("loading");
        return;
      }
      setSrc(filesApi.serveUrl(abs, serveToken));
      setState("ready");
      return;
    }
    // data: URI → Blob URL（内置 PDF 查看器不支持 data: URI）。
    let objectUrl: string | null = null;
    setState("loading");
    try {
      const bin = atob(stripDataPrefix(trimmed));
      const bytes = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i += 1) bytes[i] = bin.charCodeAt(i);
      objectUrl = URL.createObjectURL(new Blob([bytes], { type: "application/pdf" }));
      setSrc(objectUrl);
      setState("ready");
    } catch {
      setState("error");
    }
    return () => {
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [content, workspacePath, serveToken]);

  return { src, state };
}
