// 桌面端窗口关闭确认：询问「最小化到托盘 / 退出」，支持「不再询问」。
// 关闭入口统一收敛到 requestWindowClose()：
//  - TitleBar 关闭按钮：直接调用（确定性弹出确认，不依赖事件往返）
//  - 系统关闭（Alt+F4 / 任务栏 / close 命令）：onCloseRequested 拦截后转发
// 浏览器验证环境（无 Tauri）不注册监听、不做任何处理。

import { useCallback, useEffect, useState } from "react";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { useChatStore } from "../store/chatStore";
import { useCloseConfirmStore } from "../store/closeConfirmStore";

function inTauri(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

type CloseChoice = "tray" | "quit";

/** 记忆键：选择本身 / 是否「不再询问」。 */
const CHOICE_KEY = "ava-close-choice";
const REMEMBER_KEY = "ava-close-remember";

function loadPreference(): { choice: CloseChoice; remember: boolean } {
  try {
    const remember = localStorage.getItem(REMEMBER_KEY) === "1";
    const choice = localStorage.getItem(CHOICE_KEY) === "quit" ? "quit" : "tray";
    return { choice, remember };
  } catch {
    return { choice: "tray", remember: false };
  }
}

function savePreference(choice: CloseChoice, remember: boolean) {
  try {
    localStorage.setItem(CHOICE_KEY, choice);
    localStorage.setItem(REMEMBER_KEY, remember ? "1" : "0");
  } catch {
    // localStorage 不可用（隐私模式等）时静默忽略，仅本次生效
  }
}

function applyChoice(choice: CloseChoice) {
  const win = getCurrentWebviewWindow();
  if (choice === "quit") {
    // 销毁窗口 → Rust 侧 Destroyed 事件回收边车后退出
    void win.destroy();
  } else {
    // 最小化到系统托盘：仅隐藏窗口，进程与边车保持存活
    void win.hide();
  }
}

/** 请求关闭窗口：所有关闭入口的统一入口。
 * 已勾选「不再询问」则按记忆的选择直接执行，否则弹出确认弹窗。 */
export function requestWindowClose() {
  if (!inTauri()) return;
  const pref = loadPreference();
  if (pref.remember) {
    applyChoice(pref.choice);
    return;
  }
  const runningCount = useChatStore.getState().runningSessions.length;
  useCloseConfirmStore.getState().openConfirm(runningCount);
}

export function useCloseConfirmation() {
  const confirmOpen = useCloseConfirmStore((s) => s.confirmOpen);
  const runningCount = useCloseConfirmStore((s) => s.runningCount);
  const [remember, setRemember] = useState(false);

  /** 用户点击某个动作：若勾选「不再询问」则记住选择，随后执行。 */
  const chooseExit = useCallback(
    (choice: CloseChoice) => {
      if (remember) savePreference(choice, true);
      useCloseConfirmStore.getState().closeConfirm();
      applyChoice(choice);
    },
    [remember],
  );

  useEffect(() => {
    if (!inTauri()) return;
    let cancelled = false;
    let unlisten: (() => void) | undefined;

    void getCurrentWebviewWindow()
      .onCloseRequested((event) => {
        // 拦截默认关闭，转发到统一确认入口
        event.preventDefault();
        requestWindowClose();
      })
      .then((un) => {
        if (cancelled) un();
        else unlisten = un;
      })
      .catch((e) =>
        // 注册失败不再静默：系统级关闭（Alt+F4 等）将无法弹出确认，需在控制台可见
        console.warn("[close-confirm] onCloseRequested 注册失败，系统关闭将直接执行:", e),
      );

    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  const cancelExit = useCallback(() => useCloseConfirmStore.getState().closeConfirm(), []);

  return {
    confirmOpen,
    runningCount,
    remember,
    setRemember,
    minimizeToTray: useCallback(() => chooseExit("tray"), [chooseExit]),
    confirmExit: useCallback(() => chooseExit("quit"), [chooseExit]),
    cancelExit,
  };
}
