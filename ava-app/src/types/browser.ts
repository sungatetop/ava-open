// 内置浏览器类型定义（对齐 ava-server `browser_cmd.rs` 的 BrowserCommand / BrowserResult）。

/** 内置浏览器命令结果（对齐后端 BrowserResult）。 */
export interface BrowserResult {
  ok: boolean;
  data?: unknown;
  error?: string | null;
}

/** 文件载荷（set_input_files）。 */
export interface BrowserFilePayload {
  name: string;
  mime_type: string;
  base64: string;
}

/** 内置浏览器命令（tagged union，type 为 snake_case，与后端 BrowserCommand 一一对应）。 */
export type BrowserCommand =
  // Health / Eval
  | { type: "ping" }
  | { type: "eval"; script: string }
  // Actions
  | { type: "click"; selector: string; timeout_ms?: number }
  | { type: "dblclick"; selector: string; timeout_ms?: number }
  | { type: "hover"; selector: string; timeout_ms?: number }
  | { type: "fill"; selector: string; text: string; timeout_ms?: number }
  | { type: "type_text"; selector: string; text: string; timeout_ms?: number }
  | { type: "press"; selector: string; key: string; timeout_ms?: number }
  | { type: "check"; selector: string; timeout_ms?: number }
  | { type: "uncheck"; selector: string; timeout_ms?: number }
  | { type: "select_option"; selector: string; value: string; timeout_ms?: number }
  | { type: "focus"; selector: string; timeout_ms?: number }
  | { type: "blur"; selector: string; timeout_ms?: number }
  | { type: "drag_and_drop"; source: string; target: string; timeout_ms?: number }
  // Queries / State
  | { type: "text_content"; selector: string; timeout_ms?: number }
  | { type: "inner_html"; selector: string; timeout_ms?: number }
  | { type: "inner_text"; selector: string; timeout_ms?: number }
  | { type: "get_attribute"; selector: string; name: string; timeout_ms?: number }
  | { type: "input_value"; selector: string; timeout_ms?: number }
  | { type: "bounding_box"; selector: string; timeout_ms?: number }
  | { type: "is_visible"; selector: string }
  | { type: "is_checked"; selector: string }
  | { type: "is_disabled"; selector: string }
  | { type: "is_editable"; selector: string }
  | { type: "all_text_contents"; selector: string }
  | { type: "all_inner_texts"; selector: string }
  | { type: "count"; selector: string }
  // Waiting / Page
  | { type: "wait_for_selector"; selector: string; timeout_ms?: number }
  | { type: "wait_for_function"; expression: string; timeout_ms?: number }
  | { type: "title" }
  | { type: "url" }
  | { type: "content" }
  | { type: "goto"; url: string }
  | { type: "reload" }
  | { type: "go_back" }
  | { type: "go_forward" }
  | { type: "wait_for_url"; pattern: string; timeout_ms?: number }
  | { type: "scroll"; direction?: string; distance?: string }
  // Capture
  | { type: "screenshot"; path?: string | null; mode?: string }
  // Tab lifecycle
  | { type: "close_tab" }
  // Snapshot / Picker / Bridge
  | { type: "get_snapshot" }
  | { type: "save_snapshot" }
  | { type: "enable_element_picker" }
  | { type: "disable_element_picker" }
  | { type: "install_new_tab_bridge" };

/** server → 前端 WS 下发的浏览器命令帧（browser_cmd_request）。 */
export interface BrowserDispatch {
  request_id: string;
  tab_id: string;
  cmd: BrowserCommand;
}

/** 前端 → server 回传结果载荷（HTTP /v1/browser/result）。 */
export interface BrowserResultPayload {
  request_id: string;
  ok: boolean;
  data?: unknown;
  error?: string | null;
}

/** 前端 → server 上报页面状态载荷（HTTP /v1/browser/event）。 */
export interface BrowserEventPayload {
  type: string;
  payload: Record<string, unknown>;
}

/** 元素拾取引用。 */
export interface BrowserElementReference {
  id: string;
  tabId: string;
  url: string;
  tagName: string;
  selector: string;
  xpath?: string;
  text: string;
  outerHTML: string;
  innerText: string;
  timestamp: number;
}
