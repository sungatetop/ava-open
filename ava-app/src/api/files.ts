// 文件系统（File System）API。
// 对接 ava-server 的 /v1/files/* 端点，供工件渲染器读写工作区文件。

import { api, httpBase } from "./client";

/** 目录条目。 */
export interface FileEntry {
  name: string;
  type: "file" | "directory";
  path: string;
}

/** GET /v1/files/list 响应。 */
export interface FileListResponse {
  path: string;
  entries: FileEntry[];
}

/** GET /v1/files/read 响应。 */
export interface FileReadResponse {
  path: string;
  content: string;
}

/** GET /v1/files/base64 响应。 */
export interface FileBase64Response {
  path: string;
  base64: string;
}

/** GET /v1/files/search 响应（工作区文件/目录模糊搜索）。 */
export interface FileSearchResponse {
  query: string;
  entries: FileEntry[];
}

/** POST /v1/files/write|mkdir 与 DELETE /v1/files 响应。 */
export interface FileWriteResponse {
  ok: boolean;
  path: string;
}

/** DELETE /v1/files/rename 响应。 */
export interface FileRenameResponse {
  ok: boolean;
  oldPath: string;
  newPath: string;
}

/** POST /v1/uploads 响应（附件落盘元信息）。 */
export interface UploadResponse {
  path: string;
  name: string;
  mime_type: string;
  size: number;
}

/** 单个文件关联应用：id 为应用可执行路径（open-with 回传标识），name 为展示名，
 *  icon 为 exe 内嵌图标 PNG data URL（非 Windows / 提取失败为 null）。 */
export interface FileApplication {
  id: string;
  name: string;
  icon: string | null;
}

/** GET /v1/files/applications 响应（非 Windows / 枚举失败时 applications 为空）。 */
export interface FileApplicationsResponse {
  path: string;
  applications: FileApplication[];
  default: string | null;
}

/** POST /v1/files/open-with 响应。 */
export interface FileOpenWithResponse {
  ok: boolean;
}

/** 追加 workspace_path 查询参数（若有）。 */
const wpQuery = (workspacePath?: string) =>
  workspacePath ? `&workspace_path=${encodeURIComponent(workspacePath)}` : "";

// —— HTML 预览镜像 token（/v1/files/serve/{token}/*）——
// 后端对 serve 路由放行 Origin: null（沙箱 iframe 预览），token 是唯一门禁；
// 由后端启动期随机生成、进程生命周期内不变，前端拉取一次后缓存。
let serveToken: string | null = null;
let serveTokenPromise: Promise<string> | null = null;

/** 当前已缓存的镜像 token（未拉取为 null；同步读，供渲染路径使用）。 */
export function currentServeToken(): string | null {
  return serveToken;
}

/** 拉取并缓存镜像 token（并发调用共享同一请求；失败可重试）。 */
export function ensureServeToken(): Promise<string> {
  if (serveToken) return Promise.resolve(serveToken);
  serveTokenPromise ??= api
    .get<{ token: string }>("/v1/files/serve-token")
    .then((r) => {
      serveToken = r.token;
      return r.token;
    })
    .catch((err) => {
      serveTokenPromise = null;
      throw err;
    });
  return serveTokenPromise;
}

export const filesApi = {
  /** 列出目录下文件（空串表示工作区根目录，后端以 "." 表示）。 */
  list: (path = "", workspacePath?: string) => {
    const rel = path.trim() === "" ? "." : path;
    return api.get<FileListResponse>(
      `/v1/files/list?path=${encodeURIComponent(rel)}${wpQuery(workspacePath)}`,
    );
  },

  /** 读取文本文件内容。 */
  read: (path: string, workspacePath?: string) =>
    api.get<FileReadResponse>(`/v1/files/read?path=${encodeURIComponent(path)}${wpQuery(workspacePath)}`),

  /** 读取文件为 base64（供图片/音视频预览）。 */
  readBase64: (path: string, workspacePath?: string) =>
    api.get<FileBase64Response>(`/v1/files/base64?path=${encodeURIComponent(path)}${wpQuery(workspacePath)}`),

  /** 搜索工作区文件/目录（大小写不敏感子序列模糊匹配；空 query 返回根目录直接子项）。 */
  search: (query: string, workspacePath?: string) =>
    api.get<FileSearchResponse>(`/v1/files/search?query=${encodeURIComponent(query)}${wpQuery(workspacePath)}`),

  /** 写入文件。 */
  write: (path: string, content: string, workspacePath?: string) =>
    api.post<FileWriteResponse>("/v1/files/write", { path, content, ...(workspacePath ? { workspace_path: workspacePath } : {}) }),

  /** 创建目录。 */
  mkdir: (path: string, workspacePath?: string) =>
    api.post<FileWriteResponse>("/v1/files/mkdir", { path, ...(workspacePath ? { workspace_path: workspacePath } : {}) }),

  /** 删除文件/目录。 */
  del: (path: string, workspacePath?: string) =>
    api.delete<FileWriteResponse>(`/v1/files?path=${encodeURIComponent(path)}${wpQuery(workspacePath)}`),

  /** 重命名文件/目录。 */
  rename: (oldPath: string, newPath: string, workspacePath?: string) =>
    api.delete<FileRenameResponse>("/v1/files/rename", {
      oldPath,
      newPath,
      ...(workspacePath ? { workspace_path: workspacePath } : {}),
    }),

  /** 上传附件（raw body），返回服务端落盘路径（web/Tauri 统一经此接口）。
   *  缺省落数据目录 `uploads/`，传入 workspacePath 时落 `<workspacePath>/.upload/`
   *  （如团队工作空间附件目录）；保留原始文件名（同名追加序号）。 */
  upload: (blob: Blob, name: string, mimeType: string, workspacePath?: string) =>
    api.postRaw<UploadResponse>(
      `/v1/uploads?name=${encodeURIComponent(name)}&type=${encodeURIComponent(mimeType)}${
        workspacePath ? `&workspace_path=${encodeURIComponent(workspacePath)}` : ""
      }`,
      blob,
      mimeType || "application/octet-stream",
    ),

  /** 按本地路径上传（Tauri 文档类直传）：不读取/转发文件内容，仅告知服务端
   *  本地路径，由服务端复制进上传目录并返回落盘路径。 */
  uploadFromPath: (srcPath: string, name: string, mimeType: string) =>
    api.postRaw<UploadResponse>(
      `/v1/uploads?name=${encodeURIComponent(name)}&type=${encodeURIComponent(mimeType)}&src_path=${encodeURIComponent(srcPath)}`,
      new Blob([]),
      mimeType || "application/octet-stream",
    ),

  /** 枚举文件类型的系统关联应用与默认项（非 Windows 边车返回空列表）。 */
  listApplications: (path: string, workspacePath?: string) =>
    api.get<FileApplicationsResponse>(
      `/v1/files/applications?path=${encodeURIComponent(path)}${wpQuery(workspacePath)}`,
    ),

  /** 用指定关联应用打开文件（applicationId 省略时用系统默认程序）。 */
  openWith: (path: string, applicationId?: string, workspacePath?: string) =>
    api.post<FileOpenWithResponse>("/v1/files/open-with", {
      path,
      ...(applicationId ? { application_id: applicationId } : {}),
      ...(workspacePath ? { workspace_path: workspacePath } : {}),
    }),

  /** 在系统文件管理器中定位文件（server 端 explorer /select、open -R、xdg-open）。 */
  reveal: (path: string, workspacePath?: string) =>
    api.post<FileOpenWithResponse>("/v1/files/reveal", {
      path,
      ...(workspacePath ? { workspace_path: workspacePath } : {}),
    }),

  /** 拼接静态文件服务 URL（/v1/files/static/* 由后端 ServeDir 提供）。 */
  staticUrl: (path: string) => `${httpBase}/v1/files/static/${path.replace(/^\/+/, "")}`,

  /** 拼接流式文件 URL（/v1/files/raw 由后端 ServeFile 提供：Range 断点续播、
   *  MIME 推断、渐进加载不占前端内存，供 <video>/<audio>/<img>/<iframe pdf>）。 */
  rawUrl: (path: string, workspacePath?: string) =>
    `${httpBase}/v1/files/raw?path=${encodeURIComponent(path)}${wpQuery(workspacePath)}`,

  /** 拼接按绝对路径镜像的文件 URL（/v1/files/serve/{token}/* 由后端 ServeFile 提供）。
   *  路径段与磁盘目录一一对应，供 HTML 预览注入 `<base href>` 后解析同目录
   *  相对引用（js/css/图片/动态 import）。token 必传（由 `useServeToken`
   *  提供；serve 路由对 Origin: null 放行，token 是唯一访问门禁）。 */
  serveUrl: (absPath: string, token: string) =>
    `${httpBase}/v1/files/serve/${token}/${absPath
      .replace(/\\/g, "/")
      .replace(/^\/+/, "")
      .split("/")
      .map(encodeURIComponent)
      .join("/")}`,
};
