/// <reference types="vite/client" />

interface ImportMetaEnv {
  readonly VITE_AVA_HTTP?: string;
  readonly VITE_AVA_WS?: string;
  readonly VITE_AVA_TOKEN?: string;
}

interface ImportMeta {
  readonly env: ImportMetaEnv;
}

/** Tauri 壳注入的运行时全局（见 ava-app-design.md 第 2.2 节）。 */
interface Window {
  __AVA_HTTP__?: string;
  __AVA_WS__?: string;
  __AVA_TOKEN__?: string;
  __AVA_PLATFORM__?: string;
  __TAURI_INTERNALS__?: unknown;
}
