import { convertFileSrc } from "@tauri-apps/api/core";
import { filesApi } from "../api/files";

/** 是否运行在 Tauri WebView：浏览器模式无 `__TAURI_INTERNALS__`，convertFileSrc
 *  直接抛 TypeError（曾致含附件消息在 web 模式 initChat 整体失败），本地路径
 *  回退经边车 /v1/files/raw 只读端点按绝对路径加载。 */
const isTauri = () => typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

/**
 * 规范化文件路径，处理 Windows/Unix 差异和绝对/相对路径。
 */
export const normalizePath = (path: string, workspacePath: string = ""): string => {
  if (!path) return "";

  let fullPath = path.trim();

  // 处理引号和编码
  fullPath = fullPath.replace(/^["']|["']$/g, "");
  try {
    if (fullPath.includes("%")) {
      fullPath = decodeURIComponent(fullPath);
    }
  } catch {
    // ignore
  }

  // 处理 Windows 扩展路径前缀 \\?\
  fullPath = fullPath.replace(/^\\\\\?\\/, "").replace(/^\/\/\?\//, "");

  const isWindows =
    workspacePath.includes("\\") ||
    (typeof navigator !== "undefined" && /win/i.test(navigator.platform));
  const separator = isWindows ? "\\" : "/";

  // 绝对路径检测
  let isAbsolute = false;
  if (isWindows) {
    isAbsolute = /^[a-zA-Z]:/.test(fullPath) || fullPath.startsWith("\\\\") || /^[\\/][a-zA-Z]:/.test(fullPath);
    if (!isAbsolute && /^\/([a-zA-Z]:)/.test(fullPath)) {
      // 处理 /C: 这种路径
      fullPath = fullPath.substring(1);
      isAbsolute = true;
    }
  } else {
    isAbsolute = fullPath.startsWith("/");
  }

  // 处理相对路径
  if (!isAbsolute && workspacePath) {
    let cleanPath = fullPath.replace(/^(workspace[\\/]|.\/|.\\|\/|\\|\.)/i, "");
    // 如果相对路径已以 workspace 的 basename 开头，先剥离这段前缀，避免重复拼接
    const wsBasename = workspacePath.replace(/[\\/]+$/, "").split(/[\\/]/).pop();
    if (wsBasename) {
      const escaped = wsBasename.replace(/[.*+?${}()|[\]\\]/g, "\\$&");
      const prefixRe = new RegExp(`^${escaped}[\\/]+`, "i");
      if (prefixRe.test(cleanPath)) {
        cleanPath = cleanPath.replace(prefixRe, "");
      }
    }
    const ws = workspacePath.replace(/[\\/]+$/, "");
    fullPath = `${ws}${separator}${cleanPath}`;
  }

  // 统一规范化全路径的分隔符
  fullPath = isWindows ? fullPath.replace(/\//g, "\\") : fullPath.replace(/\\/g, "/");

  // 移除重复的分隔符，但保留 Windows 网络路径的开头 \\
  if (isWindows && fullPath.startsWith("\\\\")) {
    fullPath = "\\\\" + fullPath.substring(2).replace(/\\+/g, "\\");
  } else {
    fullPath = fullPath.replace(/[\\/]+/g, separator);
  }

  return fullPath;
};

/**
 * 获取本地资源的预览 URL：http/data/blob 等直接透传；
 * 本地路径经 Tauri asset 协议（convertFileSrc）转换为可加载的 URL。
 */
export const getAssetUrl = (path: string, workspacePath: string = ""): string => {
  if (!path) return "";
  if (
    path.startsWith("http") ||
    path.startsWith("data:") ||
    path.startsWith("asset:") ||
    path.startsWith("file:") ||
    path.startsWith("blob:") ||
    path.startsWith("tauri:")
  ) {
    return path;
  }

  // 浏览器模式（无 Tauri WebView）：asset 协议不可用，统一回退边车 raw 端点
  // （绝对路径白名单外只读放行，含附件上传缓存目录）。
  if (!isTauri()) {
    return filesApi.rawUrl(path, workspacePath || undefined);
  }

  // 已经是绝对路径（带盘符或 UNC）：统一转为正斜杠后直接传给 convertFileSrc，
  // 避免 normalizePath 再转回反斜杠导致 Tauri 协议解析失败。
  if (/^[a-zA-Z]:[\\/]/.test(path) || path.startsWith("\\\\") || path.startsWith("//")) {
    const cleanPath = path.replace(/\\/g, "/").replace(/^\/\/\?\//, "").replace(/^\\\\\?\\/, "");
    return convertFileSrc(cleanPath);
  }

  const fullPath = normalizePath(path, workspacePath);
  return convertFileSrc(fullPath);
};
