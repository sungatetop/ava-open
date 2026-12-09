// 内置浏览器命令接收钩子：注册 WS browser_cmd_request 处理器，卸载时清理。

import { useEffect } from "react";
import { setBrowserCmdHandler, executeBrowserDispatch } from "../utils/browserCommandHandler";

/**
 * 订阅 server 下发的内置浏览器命令（browser_cmd_request），执行后回传结果。
 * 需在浏览器视图挂载期间启用；视图卸载时清理。
 */
export function useBrowserCommands(enabled = true): void {
  useEffect(() => {
    if (!enabled) return;
    setBrowserCmdHandler((dispatch) => {
      void executeBrowserDispatch(dispatch);
    });
    return () => setBrowserCmdHandler(null);
  }, [enabled]);
}
