// 多实例同事群聊 API（对接 ava-server /v1/groups/*）。
// 群目录权威在 ava_square，本端点是 ava-server 的群镜像代理。
import { api, getBlob } from "./client";
import type { Group, GroupAttachment, GroupFile, GroupMessage } from "../types/group";

export const groupsApi = {
  /** 我的群列表（镜像快照，含待处理邀请）。 */
  list: () => api.get<{ groups: Group[]; count: number }>("/v1/groups"),

  /** 建群并邀请成员（成员为广场实例 id，不含本实例）。 */
  create: (name: string, memberInstanceIds: string[]) =>
    api.post<{ status: string; group: Group }>("/v1/groups", {
      name,
      member_instance_ids: memberInstanceIds,
    }),

  /** 追加成员（群主邀请；square 置 Invited，被邀请方收到待处理邀请）。 */
  addMembers: (id: string, memberInstanceIds: string[]) =>
    api.post<{ status: string; group: Group }>(
      `/v1/groups/${encodeURIComponent(id)}/members`,
      { member_instance_ids: memberInstanceIds },
    ),

  /** 群详情 + 成员清单（回源 square 刷新镜像）。 */
  get: (id: string) =>
    api.get<{ group: Group }>(`/v1/groups/${encodeURIComponent(id)}`),

  /** 接受邀请。 */
  accept: (id: string) =>
    api.post<{ status: string; group: Group }>(
      `/v1/groups/${encodeURIComponent(id)}/accept`,
    ),

  /** 拒绝邀请。 */
  decline: (id: string) =>
    api.post<{ status: string }>(`/v1/groups/${encodeURIComponent(id)}/decline`),

  /** 退出群聊。 */
  leave: (id: string) =>
    api.post<{ status: string }>(`/v1/groups/${encodeURIComponent(id)}/leave`),

  /** 解散群（仅群主）。 */
  dissolve: (id: string) =>
    api.post<{ status: string }>(
      `/v1/groups/${encodeURIComponent(id)}/dissolve`,
    ),

  /** 消息镜像分页（升序）。 */
  messages: (id: string, limit = 100, before?: string) =>
    api.get<{ messages: GroupMessage[]; count: number }>(
      `/v1/groups/${encodeURIComponent(id)}/messages?limit=${limit}${before ? `&before=${encodeURIComponent(before)}` : ""}`,
    ),

  /** 发送消息（真人发言；attachments 为已上传群资源区的附件元数据，可省略）。 */
  send: (id: string, content: string, mentions: string[] = [], replyTo?: string, attachments?: GroupAttachment[]) =>
    api.post<{ status: string; message: GroupMessage }>(
      `/v1/groups/${encodeURIComponent(id)}/messages`,
      {
        content,
        mentions,
        reply_to: replyTo,
        ...(attachments?.length ? { attachments } : {}),
      },
    ),

  /** 标记已读（未读清零）。 */
  markRead: (id: string) =>
    api.post<{ status: string; group: Group }>(
      `/v1/groups/${encodeURIComponent(id)}/read`,
    ),

  /** 设置本实例在该群的回复策略。 */
  setPolicy: (id: string, policy: string) =>
    api.put<{ status: string; group: Group }>(
      `/v1/groups/${encodeURIComponent(id)}/settings`,
      { policy },
    ),

  /** 群资源区文件清单（square `groups/<gid>/` 目录回源）。 */
  files: (id: string) =>
    api.get<{ files: GroupFile[]; count: number }>(
      `/v1/groups/${encodeURIComponent(id)}/files`,
    ),

  /** 上传群文件（raw body，文件名经 X-File-Name 头）。 */
  uploadFile: (id: string, file: globalThis.File) =>
    api.postRaw<{ status: string; file: GroupFile }>(
      `/v1/groups/${encodeURIComponent(id)}/files`,
      file,
      "application/octet-stream",
      { "X-File-Name": encodeURIComponent(file.name) },
    ),

  /** 拉取同步群资源本地镜像，返回镜像目录绝对路径（Canvas workspace_path 用）。 */
  workspace: (id: string) =>
    api.get<{ path: string }>(`/v1/groups/${encodeURIComponent(id)}/workspace`),

  /** 拉取群文件内容（blob；消息内预览与下载共用）。 */
  fetchBlob: (id: string, path: string) =>
    getBlob(
      `/v1/groups/${encodeURIComponent(id)}/files/download?path=${encodeURIComponent(path)}`,
    ),

  /** 下载群文件并触发浏览器保存。 */
  downloadFile: async (id: string, path: string, name: string) => {
    const blob = await groupsApi.fetchBlob(id, path);
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = name;
    a.click();
    URL.revokeObjectURL(url);
  },
};
