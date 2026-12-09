export type View =
  | "chat"
  | "settings"
  | "agent_square"
  | "orchestration"
  | "workspace"
  | "tasks"
  | "plugins"
  | "creative_canvas"
  | "agent_team"
  | "group_chat"
  | "trajectory"
  | "butler";

export type SettingsTab = "user" | "usage" | "butler_avatar" | "model" | "memory" | "archive" | "creative" | "browser" | "comfy" | "search" | "computer" | "voice" | "tts" | "permission" | "sandbox" | "devenv" | "channel" | "square" | "skill_learning" | "quick_command" | "telemetry" | "about";

export type ModalType = "info" | "success" | "warning" | "error" | "confirm" | "prompt";

export type ToastType = "success" | "error" | "info" | "warning";

export interface ToastMessage {
  id: string;
  type: ToastType;
  title: string;
  message: string;
  duration?: number;
}
