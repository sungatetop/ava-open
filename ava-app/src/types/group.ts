// 多实例同事群聊类型（镜像 ava-server GroupMirror / 群消息 JSON 契约）。

/** 智能体回复策略。 */
export type GroupPolicy = "mention_only" | "smart" | "mute";

/** 群成员（镜像自 square 群目录）。 */
export interface GroupMember {
  peer_id: string;
  name: string;
  /** `owner` | `member` */
  role: string;
  /** `Joined` | `Invited` */
  status: string;
  /** 是否为本实例自身（区分自己/他人消息渲染）。 */
  is_self?: boolean;
}

/** 群镜像（本实例视角，权威在 square）。 */
export interface Group {
  id: string;
  name: string;
  owner_id: string;
  /** 本实例角色：`owner` | `member` */
  my_role: string;
  /** 本实例状态：`Joined` | `Invited` */
  my_status: string;
  members: GroupMember[];
  /** 群创建时间（Unix 秒）。 */
  created_at: number;
  /** 未读消息数。 */
  unread: number;
  last_read_id: string | null;
  /** 回复策略：`mention_only` | `smart` | `mute` */
  policy: string;
}

/** 消息附件元数据（与后端 `attachment_meta` 同构；path 为 square `groups/<gid>/` 相对路径）。 */
export interface GroupAttachment {
  path: string;
  name: string;
  /** 字节数。 */
  size: number;
  /** `image` | `file` */
  kind: string;
}

/** 群消息。 */
export interface GroupMessage {
  id: string;
  group_id: string;
  sender_id: string;
  sender_name: string;
  /** `user`（真人）| `auto`（智能体）| `system`（系统） */
  sender_role: string;
  /** `text` | `file`（带附件）| `system` */
  kind: string;
  content: string;
  mentions: string[];
  reply_to: string | null;
  /** 附件元数据（非空时消息 kind=file；纯文本消息缺省）。 */
  attachments?: GroupAttachment[];
  /** RFC3339 时间戳。 */
  timestamp: string;
}

/** 群资源区文件（square `groups/<gid>/` 目录条目）。 */
export interface GroupFile {
  /** square 相对路径（下载凭据）。 */
  path: string;
  name: string;
  is_dir?: boolean;
  /** 字节数。 */
  size: number;
  /** 上传者显示名。 */
  owner_name?: string;
  /** Unix 秒。 */
  created_at: number;
  modified_at: number;
}

/** 广场已注册实例（建群选人用，镜像 square PeerInfo）。 */
export interface SquarePeer {
  id: string;
  card?: { name?: string; description?: string };
  /** square 实例状态（小写）：`active`（WS 在线）| `idle`（已注册未连 WS）| `busy` | `offline` */
  status?: string;
  /** 是否为本实例自身（服务端标注）。 */
  is_self?: boolean;
  /** 卡片签名三态（阶段 6 P1）：`verified` / `none` / `invalid`；旧广场缺省。 */
  signature_status?: SquareSignatureStatus;
}

/** 实例卡片签名三态（阶段 6 P1 TOFU，square `signature_status`）。 */
export type SquareSignatureStatus = "verified" | "none" | "invalid";
